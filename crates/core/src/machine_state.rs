//! The machine-state class's rules: which paths are members, and which
//! content is a credential whatever its path.
//!
//! The collector, the render guard and snapshot validation all read the
//! one table here, so a path cannot be a member to one of them and
//! ordinary to another. The types are in
//! [`crate::types::machine_state`].

use crate::types::machine_state::{CarriableMember, MachineStateMember};

/// How a rule matches a normalized absolute path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMatch {
    /// The whole path.
    Exact(&'static str),
    /// Segment-wise `*` and `?`, as the unowned walk's silent globs; a
    /// trailing `/*` (or a trailing `*` after a fixed stem) matches any
    /// depth below ([`match_glob`]).
    Glob(&'static str),
    /// A path-boundary prefix, written with its trailing slash.
    Prefix(&'static str),
    /// The final component ends with this text.
    BasenameSuffix(&'static str),
}

impl PathMatch {
    /// Whether `path`, already normalized, matches.
    pub fn matches(self, path: &str) -> bool {
        match self {
            Self::Exact(p) => path == p,
            Self::Glob(g) => match_glob(g, path),
            Self::Prefix(p) => path.starts_with(p),
            Self::BasenameSuffix(s) => path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.len() > s.len() && name.ends_with(s)),
        }
    }
}

/// What a matched rule says the path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleTarget {
    /// Content never held.
    Withheld(MachineStateMember),
    /// Content held, excluded by default, overridable.
    Carriable(CarriableMember),
}

impl RuleTarget {
    /// The member the rule names.
    pub fn member(self) -> MachineStateMember {
        match self {
            Self::Withheld(m) => m,
            Self::Carriable(m) => MachineStateMember::Carriable(m),
        }
    }
}

use MachineStateMember as M;
use PathMatch::{BasenameSuffix, Exact, Glob, Prefix};
use RuleTarget::{Carriable as C, Withheld as W};

/// The class's path rules. First match wins: the SSH certificate rule
/// precedes the key rule so `*-cert.pub` is not swallowed by it.
pub const RULES: &[(PathMatch, RuleTarget)] = &[
    (Exact("/etc/machine-id"), W(M::MachineId)),
    (
        Exact("/etc/insights-client/machine-id"),
        W(M::InsightsState),
    ),
    (Glob("/etc/insights-client/.*"), W(M::InsightsState)),
    (
        Exact("/etc/rhsm/facts/insights-client.facts"),
        W(M::InsightsState),
    ),
    (Glob("/etc/pki/consumer/*"), W(M::RhsmConsumer)),
    (Glob("/etc/pki/entitlement/*"), W(M::RhsmEntitlement)),
    (Glob("/etc/lvm/devices/*"), W(M::LvmSystemDevices)),
    (Exact("/etc/krb5.keytab"), W(M::KerberosKeytab)),
    (Glob("/etc/krb5.keytab.*"), W(M::KerberosKeytab)),
    (BasenameSuffix(".keytab"), W(M::KerberosKeytab)),
    (
        Glob("/etc/ssh/ssh_host_*-cert.pub"),
        W(M::SshHostCertificate),
    ),
    (Glob("/etc/ssh/ssh_host_*"), W(M::SshHostKey)),
    (Prefix("/etc/pki/tls/private/"), W(M::PrivateKeyFile)),
    (Glob("/etc/cockpit/ws-certs.d/*.key"), W(M::PrivateKeyFile)),
    (Prefix("/etc/pki/libvirt/private/"), W(M::PrivateKeyFile)),
    (Prefix("/etc/puppetlabs/puppet/ssl/"), W(M::ConfigAgentKey)),
    (Prefix("/etc/salt/pki/minion/"), W(M::ConfigAgentKey)),
    (Exact("/etc/chef/client.pem"), W(M::ConfigAgentKey)),
    // Service secrets at fixed paths, which redaction does not parse:
    // chrony's NTP keys (`<id> <hash> HEX:<key>` lines; a `%ghost` on
    // RHEL 10, a plain `%config` file on RHEL 9), bind's rndc HMAC secret
    // (`rndc-confgen` puts it inline in `rndc.conf` when run without
    // `-a`), and the private keys `unbound-control-setup` writes.
    (Exact("/etc/chrony.keys"), W(M::ServiceKey)),
    (Exact("/etc/rndc.key"), W(M::ServiceKey)),
    (Exact("/etc/rndc.conf"), W(M::ServiceKey)),
    (Exact("/etc/unbound/unbound_control.key"), W(M::ServiceKey)),
    (Exact("/etc/unbound/unbound_server.key"), W(M::ServiceKey)),
    (
        Exact("/etc/iscsi/initiatorname.iscsi"),
        C(CarriableMember::IscsiInitiatorName),
    ),
    (
        Exact("/etc/salt/minion_id"),
        C(CarriableMember::SaltMinionId),
    ),
    (
        Exact("/etc/ipa/default.conf"),
        C(CarriableMember::IpaDefaultConf),
    ),
    (Exact("/etc/hostname"), C(CarriableMember::Hostname)),
    (
        Exact("/etc/rhsm/syspurpose/syspurpose.json"),
        C(CarriableMember::Syspurpose),
    ),
    (Exact("/etc/nvme/hostnqn"), C(CarriableMember::NvmeHostId)),
    (Exact("/etc/nvme/hostid"), C(CarriableMember::NvmeHostId)),
    (
        Exact("/etc/authselect/switchable-auth"),
        C(CarriableMember::AuthselectSwitchable),
    ),
    (Exact("/etc/grub.d/00_tuned"), C(CarriableMember::GrubTuned)),
];

/// The class rule `path` matches, after normalizing it. `None` for an
/// ordinary path, or one that does not normalize.
pub fn classify_path(path: &str) -> Option<RuleTarget> {
    let path = normal_path(path)?;
    RULES
        .iter()
        .find(|(m, _)| m.matches(&path))
        .map(|(_, target)| *target)
}

/// The suffixes rpm gives the copy it keeps beside a config file it did
/// not overwrite: the old file on removal or upgrade (`.rpmsave`), the
/// new default it did not install (`.rpmnew`), the file it replaced
/// (`.rpmorig`).
pub const RPM_BACKUP_SUFFIXES: [&str; 3] = [".rpmsave", ".rpmnew", ".rpmorig"];

/// The file `path` is rpm's copy of: `path` with every rpm backup suffix
/// ([`RPM_BACKUP_SUFFIXES`]) taken off its end, or `None` when it has
/// none or no name is left. A copy holds what its file held, so
/// `/etc/chrony.keys.rpmsave` holds chrony's keys, though no rule names
/// that path.
pub fn rpm_backup_base(path: &str) -> Option<&str> {
    let mut base = path;
    while let Some(stripped) = RPM_BACKUP_SUFFIXES
        .iter()
        .find_map(|suffix| base.strip_suffix(suffix))
    {
        base = stripped;
    }
    (base.len() < path.len() && !base.is_empty() && !base.ends_with('/')).then_some(base)
}

/// Lexical normalization: drop empty and `.` components and lead with
/// `/`. `None` for `..`, a NUL or other control character, or a path with
/// no component. The export's `Destination` performs the same pass, so
/// `etc/ssh/x`, `/etc/./ssh/x` and `/etc//ssh/x` are one path to the
/// classifier and to the stager.
pub fn normal_path(path: &str) -> Option<String> {
    if path
        .chars()
        .any(|c| c.is_control() || is_line_terminator(c))
    {
        return None;
    }
    let mut normal = String::with_capacity(path.len() + 1);
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => return None,
            name => {
                normal.push('/');
                normal.push_str(name);
            }
        }
    }
    (!normal.is_empty()).then_some(normal)
}

/// The Unicode line and paragraph separators, which are not `char::is_control`.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}')
}

/// The suffixes SQLite gives the files beside a database: in WAL mode the
/// write-ahead log and its shared-memory index, otherwise the rollback
/// journal, which holds the pages a transaction is replacing and is kept
/// after an interrupted one or under a persistent journal mode.
const SQLITE_COMPANION_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// The file names of NSS key databases that have SQLite companion files.
/// A companion beside a missing database of one of these names is
/// withheld by name, since nothing is left to say whether its database
/// held keys. The legacy `key3.db` is a Berkeley DB file and has no
/// SQLite companions.
const NSS_SQLITE_KEY_DATABASE_NAMES: [&str; 1] = ["key4.db"];

/// The database `path` is a companion file of by its name
/// ([`SQLITE_COMPANION_SUFFIXES`]), or `None` when the name has no such
/// suffix or nothing before it.
fn sqlite_companion_main(path: &str) -> Option<&str> {
    SQLITE_COMPANION_SUFFIXES
        .iter()
        .find_map(|suffix| path.strip_suffix(suffix))
        .filter(|database| !database.is_empty() && !database.ends_with('/'))
}

/// Matches a path against a glob pattern.
///
/// Patterns ending in `*` after a fixed stem match any path starting with
/// the stem, at any depth. A `*` in an intermediate segment matches
/// exactly one segment.
pub fn match_glob(pattern: &str, path: &str) -> bool {
    if glob_match_simple(pattern, path) {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*')
        && path.starts_with(prefix)
    {
        return true;
    }
    let pat_parts: Vec<&str> = pattern.split('/').collect();
    let path_parts: Vec<&str> = path.split('/').collect();
    match_parts(&pat_parts, &path_parts)
}

/// Matches path segments against pattern segments. A `*` in a
/// non-terminal position matches exactly one segment; in the terminal
/// position, one or more remaining segments.
fn match_parts(pat: &[&str], path: &[&str]) -> bool {
    let mut pi = 0;
    let mut qi = 0;
    while pi < pat.len() && qi < path.len() {
        if pi == pat.len() - 1 && pat[pi] == "*" {
            return true;
        }
        if !glob_match_simple(pat[pi], path[qi]) {
            return false;
        }
        pi += 1;
        qi += 1;
    }
    pi == pat.len() && qi == path.len()
}

/// `*` (any sequence) and `?` (one character) over one string.
fn glob_match_simple(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_pi, mut star_ti) = (usize::MAX, 0);
    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = pi;
            star_ti = ti;
            pi += 1;
        } else if star_pi != usize::MAX {
            pi = star_pi + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

/// How many bytes the keytab header sniff reads, the first of the gate's
/// two prefix reads; the DER sniff ([`DER_HEAD_MAX`]) is the second.
pub const KEYTAB_HEADER_LEN: usize = 2;

/// The first two bytes of a Kerberos keytab: file format version 1 or 2.
const KEYTAB_HEADERS: [[u8; KEYTAB_HEADER_LEN]; 2] = [[0x05, 0x01], [0x05, 0x02]];

/// Whether `head` starts with a keytab header.
pub fn is_keytab_header(head: &[u8]) -> bool {
    KEYTAB_HEADERS.iter().any(|h| head.starts_with(h))
}

/// The credential member `content` is by its bytes, whatever its path: a
/// keytab by its header, a Java or PuTTY keystore by its first
/// [`DER_HEAD_MAX`] bytes ([`keystore_credential`]), an NSS key database
/// by its records anywhere in it ([`is_nss_key_database`]), or a file
/// that is a private key and nothing else ([`is_whole_file_private_key`]).
pub fn credential_content(content: &[u8]) -> Option<MachineStateMember> {
    if is_keytab_header(content) {
        return Some(MachineStateMember::KerberosKeytab);
    }
    if let Some(member) = keystore_credential(&content[..content.len().min(DER_HEAD_MAX)]) {
        return Some(member);
    }
    if is_nss_key_database(content) {
        return Some(MachineStateMember::PrivateKeyFile);
    }
    let text = std::str::from_utf8(content).ok()?;
    is_whole_file_private_key(text).then_some(MachineStateMember::PrivateKeyFile)
}

/// What every private-key PEM label ends with: `PRIVATE KEY`, `ENCRYPTED
/// PRIVATE KEY`, `RSA PRIVATE KEY`, `EC PRIVATE KEY`, `DSA PRIVATE KEY`,
/// `OPENSSH PRIVATE KEY`.
const PRIVATE_KEY_LABEL_SUFFIX: &str = "PRIVATE KEY";

/// The OpenPGP armor labels of a secret key (RFC 4880 § 6.2): `PGP
/// PRIVATE KEY BLOCK`, and `PGP SECRET KEY BLOCK` as PGP 2 wrote it. Their
/// bodies open with armor headers (`Version:`, `Comment:`) whose values
/// are free text, and close with a `=` checksum line.
const PGP_PRIVATE_KEY_LABELS: [&str; 2] = ["PGP PRIVATE KEY BLOCK", "PGP SECRET KEY BLOCK"];

/// What kind of private-key block a `BEGIN` label opens, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyArmor {
    /// A PEM label ending with [`PRIVATE_KEY_LABEL_SUFFIX`]: RFC 1421
    /// headers only.
    Pem,
    /// One of [`PGP_PRIVATE_KEY_LABELS`]: armor headers with free-text
    /// values.
    Pgp,
}

impl KeyArmor {
    /// The kind of private-key block `label` names, or `None` for any
    /// other label (a certificate, a public key block).
    fn of(label: &[u8]) -> Option<Self> {
        if PGP_PRIVATE_KEY_LABELS.iter().any(|l| l.as_bytes() == label) {
            Some(Self::Pgp)
        } else if label.ends_with(PRIVATE_KEY_LABEL_SUFFIX.as_bytes()) {
            Some(Self::Pem)
        } else {
            None
        }
    }
}

/// PEM labels that may sit beside a private key in a key file.
const COMPANION_LABELS: &[&str] = &[
    "CERTIFICATE",
    "PGP PUBLIC KEY BLOCK",
    "TRUSTED CERTIFICATE",
    "X509 CRL",
    "EC PARAMETERS",
    "DH PARAMETERS",
    "DSA PARAMETERS",
];

/// Lines `openssl pkcs12` writes before each block, matched at the start
/// of an unindented line.
const ENVELOPE_PREFIXES: &[&str] = &["Bag Attributes", "Key Attributes", "subject=", "issuer="];

const PEM_BEGIN: &str = "-----BEGIN ";
const PEM_END: &str = "-----END ";
const PEM_DASHES: &str = "-----";

/// Every line outside a PEM block is blank, a `#` comment or `openssl`
/// envelope metadata, every block's label is a private-key label (a PEM
/// label ending `PRIVATE KEY`, or OpenPGP secret key armor) or a
/// companion, and at least one block is a private key. Any other line (an
/// application setting) makes the file configuration, and a key embedded
/// in it is left to redaction. A block that never ends counts as a block
/// to the end of the file, so a cut-off key is still a key.
pub fn is_whole_file_private_key(content: &str) -> bool {
    let mut open_label: Option<&str> = None;
    let mut has_key = false;
    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(label) = open_label {
            if pem_label(line, PEM_END) == Some(label) {
                open_label = None;
            }
            continue;
        }
        if let Some(label) = pem_label(line, PEM_BEGIN) {
            if KeyArmor::of(label.as_bytes()).is_some() {
                has_key = true;
            } else if !COMPANION_LABELS.contains(&label) {
                return false;
            }
            open_label = Some(label);
            continue;
        }
        let envelope = line.trim().is_empty()
            || line.starts_with('#')
            || line.starts_with([' ', '\t'])
            || ENVELOPE_PREFIXES.iter().any(|p| line.starts_with(p));
        if !envelope {
            return false;
        }
    }
    has_key
}

/// How many bytes the unmanaged payload check reads at a time. Its memory
/// is this buffer, one PEM label of at most [`PEM_LABEL_MAX`] bytes and a
/// few counters, whatever the file's length.
pub const PAYLOAD_READ_CHUNK: usize = 64 * 1024;

/// The longest PEM label [`PemKeyFinder`] reads. RFC 7468's labels, and
/// every private-key label, are far shorter.
const PEM_LABEL_MAX: usize = 64;

/// How many base64 characters of key material make a private key when no
/// private-key `END` marker closes the body: it is cut off, or other text
/// ends it. Fewer is a template, a placeholder or text that quotes the
/// marker; a whole key that short always ends at its `END` marker
/// ([`CLOSED_KEY_MATERIAL_MIN`]).
const KEY_MATERIAL_MIN: usize = 64;

/// How many base64 characters of key material make a private key when a
/// private-key `END` marker closes the body: the smallest complete private
/// key PEM carries. That is SEC1 (`EC PRIVATE KEY`) as OpenSSL 1.0.2's
/// library writes it under `EC_PKEY_NO_PARAMETERS`, with neither curve
/// parameters nor public key, and the private key written with
/// `BN_num_bytes`, unpadded:
///
/// - SEQUENCE header 2 + version 3 + private key header 2 + a nonzero
///   one-byte private key 1 = 8 bytes, 12 base64 characters; an 11-byte
///   private key is 18 bytes, 24 characters (`MBACAQEECwEjRWeJq83vASNF`);
/// - padded to the curve, as later OpenSSL writes it, secp112r1's 14
///   bytes give 21 bytes, 28 characters;
/// - with the named curve, `[0]` 2 + OID 7 more: 30 bytes, 40 characters,
///   the smallest `openssl ec -no_public` writes (P-224 is 44 bytes, 60);
/// - encrypted with RFC 1421 headers, 30 bytes pad to 32: 44 characters;
/// - with the public key, PKCS#8 (Ed25519 and X25519 are 48 bytes, 64), a
///   PKCS#1 RSA key (OpenSSL generates 512 bits or more) or any OpenSSH
///   key: more.
///
/// The longest text a closed marker pair holds in the controls this must
/// not withhold (JSON and minified JavaScript delimiters, prose,
/// templates) is 3 characters.
pub const CLOSED_KEY_MATERIAL_MIN: usize = 12;

/// The run of dashes both PEM markers start with.
const PEM_DASH_RUN: usize = PEM_DASHES.len();

/// The hex digits of a `\uXXXX` escape.
const UNICODE_ESCAPE_DIGITS: u8 = 4;

/// The credential member an unmanaged payload is by its bytes, read from
/// `reader` to its end, binary-safe and in bounded memory
/// ([`PAYLOAD_READ_CHUNK`] and [`DER_HEAD_MAX`]): a keytab by its first
/// two bytes, which wins; a DER private key or a PKCS#12 archive by the
/// structure its first bytes open ([`der_credential`]), or a Java or PuTTY
/// keystore by its first bytes ([`keystore_credential`]); else a private
/// key when an NSS key database's records ([`NssKeyScan`]) or a PEM
/// private-key block ([`PemKeyFinder`]) appear anywhere in it.
/// The verdict is reached only from what the file holds; no part of a
/// file stands in for the whole of it, except that a DER structure is
/// read from the start, where its outer header is, and a Java or PuTTY
/// keystore from its first [`DER_HEAD_MAX`] bytes.
pub fn payload_credential(reader: &mut dyn io::Read) -> io::Result<Option<MachineStateMember>> {
    let mut buf = vec![0; PAYLOAD_READ_CHUNK];
    let mut head = Vec::with_capacity(KEYTAB_HEADER_LEN);
    let mut der_judged = false;
    let mut nss = NssKeyScan::default();
    let mut finder = PemKeyFinder::default();
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let chunk = &buf[..n];
        let mut past_head = chunk;
        if head.len() < DER_HEAD_MAX {
            let had = head.len();
            let take = (DER_HEAD_MAX - had).min(n);
            head.extend_from_slice(&chunk[..take]);
            past_head = &chunk[take..];
            if had < KEYTAB_HEADER_LEN && is_keytab_header(&head) {
                return Ok(Some(MachineStateMember::KerberosKeytab));
            }
        }
        if nss.feed(&head, chunk, past_head) {
            return Ok(Some(MachineStateMember::PrivateKeyFile));
        }
        if !der_judged && head.len() == DER_HEAD_MAX {
            der_judged = true;
            if let Some(member) = head_credential(&head) {
                return Ok(Some(member));
            }
        }
        if finder.feed(chunk) {
            return Ok(Some(MachineStateMember::PrivateKeyFile));
        }
    }
    if !der_judged && let Some(member) = head_credential(&head) {
        return Ok(Some(member));
    }
    if nss.finish(&head) {
        return Ok(Some(MachineStateMember::PrivateKeyFile));
    }
    Ok(finder
        .finish()
        .then_some(MachineStateMember::PrivateKeyFile))
}

/// The credential a payload's first [`DER_HEAD_MAX`] bytes (or all of a
/// shorter file) show: a DER private key or PKCS#12 archive
/// ([`der_credential`]), else a keystore ([`keystore_credential`]).
fn head_credential(head: &[u8]) -> Option<MachineStateMember> {
    der_credential(head).or_else(|| keystore_credential(head))
}

/// The magic a Java JKS keystore opens with.
const JKS_MAGIC: [u8; 4] = [0xfe, 0xed, 0xfe, 0xed];
/// The magic a Java JCEKS keystore opens with.
const JCEKS_MAGIC: [u8; 4] = [0xce, 0xce, 0xce, 0xce];
/// The format version after either magic, a big-endian u32: JKS writes 1
/// or 2, JCEKS 2.
const JAVA_KEYSTORE_VERSIONS: [[u8; 4]; 2] = [[0, 0, 0, 1], [0, 0, 0, 2]];
/// What a PuTTY private key file's first line opens with, before its
/// format version and a colon: `PuTTY-User-Key-File-2:`, `-3:`.
const PPK_PREFIX: &[u8] = b"PuTTY-User-Key-File-";
/// The header every SQLite 3 database opens with.
const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
/// The schema record of NSS's private-key table in each of SQLite's text
/// encodings (UTF-8, UTF-16LE, UTF-16BE): the record's `type` and `name`
/// fields, `table` and `nssPrivate`, which SQLite stores side by side.
/// Only an NSS key database (`key4.db`) has that table; the certificate
/// database (`cert9.db`) has `nssPublic` instead.
///
/// Which page holds the record depends on the page size and the length of
/// the schema, so it is searched for through the whole file. A page can
/// split it only where its layout keeps too few of the record's bytes on
/// its own page ([`sqlite_schema_record_may_split`]), and such a file is
/// withheld without the search.
const NSS_KEY_TABLE_RECORDS: [&[u8]; 3] = [
    b"tablenssPrivate",
    b"t\0a\0b\0l\0e\0n\0s\0s\0P\0r\0i\0v\0a\0t\0e\0",
    b"\0t\0a\0b\0l\0e\0n\0s\0s\0P\0r\0i\0v\0a\0t\0e",
];
/// The length of the database header that opens an SQLite file.
const SQLITE_DB_HEADER_LEN: usize = 100;
/// Where the SQLite header holds the page size, a big-endian u16 in
/// which 1 stands for [`SQLITE_PAGE_SIZE_MAX`].
const SQLITE_PAGE_SIZE_AT: usize = 16;
/// The largest SQLite page size, which the header writes as 1.
const SQLITE_PAGE_SIZE_MAX: usize = 65536;
/// Where the SQLite header holds the bytes reserved at the end of every
/// page, one byte.
const SQLITE_RESERVED_AT: usize = 20;
/// Where the SQLite header holds the text encoding, a big-endian u32 of
/// which SQLite reads the low two bits: 2 is UTF-16LE, 3 UTF-16BE, and 1
/// or 0 UTF-8.
const SQLITE_ENCODING_AT: usize = 56;
/// The highest of SQLite's text encoding values that means UTF-8.
const SQLITE_UTF8_MAX: u32 = 1;
/// The longest record header the `nssPrivate` schema record can have:
/// its own length, one byte while the header is under 128, then the
/// serial types of `type`, `name`, `tbl_name` and `rootpage`, a byte
/// each for these values, and of `sql`, a varint of up to 9 bytes.
const SQLITE_SCHEMA_RECORD_HEADER_MAX: usize = 14;

/// The Berkeley DB 1.85 hash magic (0x061561) at offset 0, in either byte
/// order: the format of NSS's legacy `key3.db`, and of its `cert8.db` and
/// `secmod.db` too.
const DBM_HASH_MAGICS: [[u8; 4]; 2] = [[0x00, 0x06, 0x15, 0x61], [0x61, 0x15, 0x06, 0x00]];
/// The DER encoding of the PKCS#12 arc, 1.2.840.113549.1.12, which opens
/// every PKCS#12 password-based encryption algorithm OID.
const PKCS12_OID_ARC: [u8; 8] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x0c];
/// What only a legacy NSS key database holds, searched for through the
/// whole file: the keys of its password salt and password check records,
/// which NSS writes when it creates the database, and [`PKCS12_OID_ARC`],
/// which opens the encryption algorithm of each private key entry. Either
/// kind names the file alone. Where they sit depends on the hash of every
/// key in the file: a real 40-key database had its password records at
/// byte 24491 and its first key entry at 4705. NSS's dbm `cert8.db` and
/// `secmod.db` hold none of them.
const NSS_LEGACY_KEY_RECORDS: [&[u8]; 3] = [b"global-salt", b"password-check", &PKCS12_OID_ARC];

/// Every fixed prefix [`keystore_credential`] recognizes a file by.
const KEYSTORE_PREFIXES: [&[u8]; 6] = [
    &JKS_MAGIC,
    &JCEKS_MAGIC,
    PPK_PREFIX,
    SQLITE_HEADER,
    &DBM_HASH_MAGICS[0],
    &DBM_HASH_MAGICS[1],
];

/// The credential a keystore payload is, read from `head`, its first
/// [`DER_HEAD_MAX`] bytes or all of it, by content and never by name:
///
/// - a Java JKS or JCEKS keystore: its magic, then version 1 or 2;
/// - a PuTTY private key (`.ppk`): its first line opens
///   `PuTTY-User-Key-File-`, a version and a colon;
///
/// the first a [`MachineStateMember::JavaKeystore`], the second a
/// [`MachineStateMember::PrivateKeyFile`]. A Java keystore is withheld
/// whatever it holds, a truststore of certificates only included: telling
/// the two apart means walking every entry, which can run past the
/// prefix. An NSS key database is not decided here, from
/// the first bytes: its records can sit anywhere ([`is_nss_key_database`]).
fn keystore_credential(head: &[u8]) -> Option<MachineStateMember> {
    let java = [JKS_MAGIC, JCEKS_MAGIC].iter().any(|magic| {
        head.strip_prefix(magic.as_slice())
            .is_some_and(|rest| JAVA_KEYSTORE_VERSIONS.iter().any(|v| rest.starts_with(v)))
    });
    let ppk = head.strip_prefix(PPK_PREFIX).is_some_and(|rest| {
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        digits > 0 && rest.get(digits) == Some(&b':')
    });
    if java {
        Some(MachineStateMember::JavaKeystore)
    } else {
        ppk.then_some(MachineStateMember::PrivateKeyFile)
    }
}

/// The records that make the NSS database `head` opens a key database:
/// [`NSS_KEY_TABLE_RECORDS`] for SQLite, [`NSS_LEGACY_KEY_RECORDS`] for
/// Berkeley DB 1.85 hash, `None` for any other file. `head` is at least
/// [`SQLITE_HEADER`]'s length, or all of a shorter file.
fn nss_key_records(head: &[u8]) -> Option<&'static [&'static [u8]]> {
    if head.starts_with(SQLITE_HEADER) {
        Some(&NSS_KEY_TABLE_RECORDS)
    } else if DBM_HASH_MAGICS.iter().any(|m| head.starts_with(m)) {
        Some(&NSS_LEGACY_KEY_RECORDS)
    } else {
        None
    }
}

/// Whether an SQLite database opening with `head` can keep too few bytes
/// of a schema record on its page for [`NSS_KEY_TABLE_RECORDS`] to show
/// in it: the rest of the record runs onto an overflow page, so no
/// contiguous marker exists. A header too short to read can.
///
/// A table leaf keeps at least `((U - 12) * 32 / 255) - 23` bytes of a
/// record on its page, where `U` is the page size less the reserved
/// bytes (SQLite's file format, "B-tree Pages"). The marker ends by
/// [`SQLITE_SCHEMA_RECORD_HEADER_MAX`] plus its own length: 15 bytes in
/// UTF-8 and 30 in UTF-16. So UTF-8 is always safe, `U` being at least
/// 480, and UTF-16 is not on 512-byte pages, where at most 39 bytes are
/// sure to stay. NSS writes neither UTF-16 nor reserved bytes, so a file
/// this withholds is one NSS did not make, or one rebuilt from it.
fn sqlite_schema_record_may_split(head: &[u8]) -> bool {
    let Some(header) = head.get(..SQLITE_DB_HEADER_LEN) else {
        return true;
    };
    let field = |at: usize, len: usize| {
        header[at..at + len]
            .iter()
            .fold(0, |n, &b| n << 8 | u32::from(b))
    };
    let marker_len = if field(SQLITE_ENCODING_AT, 4) & 3 <= SQLITE_UTF8_MAX {
        NSS_KEY_TABLE_RECORDS[0].len()
    } else {
        NSS_KEY_TABLE_RECORDS[1].len()
    };
    let page_size = match field(SQLITE_PAGE_SIZE_AT, 2) {
        1 => SQLITE_PAGE_SIZE_MAX,
        n => n as usize,
    };
    let usable = page_size.saturating_sub(field(SQLITE_RESERVED_AT, 1) as usize);
    let kept = (usable.saturating_sub(12) * 32 / 255).saturating_sub(23);
    kept < SQLITE_SCHEMA_RECORD_HEADER_MAX + marker_len
}

/// Whether `content`, a whole file, is an NSS key database: SQLite
/// (`key4.db`) or Berkeley DB 1.85 hash (`key3.db`) holding one of its
/// format's key records anywhere ([`nss_key_records`]), or an SQLite
/// file whose layout can split the record that would name it
/// ([`sqlite_schema_record_may_split`]). The certificate and module
/// databases (`cert9.db`, `cert8.db`, `secmod.db`) hold certificates,
/// public keys and module settings only and are not credentials.
fn is_nss_key_database(content: &[u8]) -> bool {
    (content.starts_with(SQLITE_HEADER) && sqlite_schema_record_may_split(content))
        || nss_key_records(content)
            .is_some_and(|records| records.iter().any(|r| contains(content, r)))
}

/// [`is_nss_key_database`] a read at a time, for [`payload_credential`],
/// which reads every payload to its end.
#[derive(Default)]
enum NssKeyScan {
    /// Fewer bytes than [`SQLITE_DB_HEADER_LEN`] read: the format, and an
    /// SQLite file's layout, are not known.
    #[default]
    Undecided,
    /// Not an NSS database.
    Other,
    /// An NSS database, and the records that make it a key database.
    Searching {
        records: &'static [&'static [u8]],
        /// The last bytes searched, one fewer than the longest record, so
        /// a record split across two reads is still found.
        tail: Vec<u8>,
    },
}

impl NssKeyScan {
    /// Take one read: `head` is the payload's first bytes so far, this
    /// read's share included, `read` the whole read and `past_head` what
    /// of it `head` did not take. Returns whether a key record is found.
    fn feed(&mut self, head: &[u8], read: &[u8], past_head: &[u8]) -> bool {
        if let Self::Undecided = self {
            if head.len() < SQLITE_DB_HEADER_LEN {
                return false;
            }
            return self.start(head) || self.search(past_head);
        }
        self.search(read)
    }

    /// At the payload's end: decide a file too short to have been
    /// decided, from `head`, all of it.
    fn finish(&mut self, head: &[u8]) -> bool {
        if let Self::Undecided = self {
            return self.start(head);
        }
        false
    }

    /// Decide the scan for a payload that opens with `head`, then search
    /// `head`. An SQLite file whose layout can split the schema record
    /// is a key database without the search
    /// ([`sqlite_schema_record_may_split`]).
    fn start(&mut self, head: &[u8]) -> bool {
        if head.starts_with(SQLITE_HEADER) && sqlite_schema_record_may_split(head) {
            *self = Self::Other;
            return true;
        }
        *self = match nss_key_records(head) {
            Some(records) => Self::Searching {
                records,
                tail: Vec::new(),
            },
            None => Self::Other,
        };
        self.search(head)
    }

    /// Whether a record occurs in the bytes searched so far followed by
    /// `bytes`, ending in `bytes`.
    fn search(&mut self, bytes: &[u8]) -> bool {
        let Self::Searching { records, tail } = self else {
            return false;
        };
        let records: &[&[u8]] = records;
        let keep = records.iter().map(|r| r.len()).max().unwrap_or(0) - 1;
        let mut seam = std::mem::take(tail);
        seam.extend_from_slice(&bytes[..bytes.len().min(keep)]);
        let found = records
            .iter()
            .any(|r| contains(&seam, r) || contains(bytes, r));
        *tail = if bytes.len() >= keep {
            bytes[bytes.len() - keep..].to_vec()
        } else {
            seam[seam.len().saturating_sub(keep)..].to_vec()
        };
        found
    }
}

/// Whether `head`, a file's first bytes, can open one of the prefixes
/// [`keystore_credential`] recognizes, so the read gate's two-byte sniff
/// reads [`DER_HEAD_MAX`] for every file the classifier would name.
fn may_open_keystore(head: &[u8]) -> bool {
    !head.is_empty()
        && KEYSTORE_PREFIXES
            .iter()
            .any(|p| p.starts_with(&head[..head.len().min(p.len())]))
}

/// Whether `needle` occurs anywhere in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// How many bytes from a payload's start the DER check reads. Every
/// structure it recognizes is identified by its outer SEQUENCE header and
/// the first elements inside it, at the start of the file; the longest
/// walk is a PKCS#1 RSA key's nine INTEGER headers, and a multi-prime
/// key's first `otherPrimeInfos` entry after them, which a 16 KiB prefix
/// holds for keys of over 16,000 bits. An element with an indefinite
/// length that the check steps over must end within the prefix too.
pub const DER_HEAD_MAX: usize = 16 * 1024;

/// ASN.1 universal tags the DER check reads.
const DER_INTEGER: u8 = 0x02;
const DER_OCTET_STRING: u8 = 0x04;
const DER_OID: u8 = 0x06;
const DER_SEQUENCE: u8 = 0x30;
/// SEC1's optional `[0] parameters` and `[1] publicKey`.
const DER_CONTEXT_0: u8 = 0xa0;
const DER_CONTEXT_1: u8 = 0xa1;
/// The low tag bits that mean the tag number follows in base-128 octets.
const DER_HIGH_TAG: u8 = 0x1f;
/// A tag's class and constructed bits, the top three of its first octet.
const DER_TAG_FORM: u8 = 0xe0;
/// The constructed bit of a tag.
const DER_CONSTRUCTED: u8 = 0x20;
/// A base-128 tag octet's continuation bit.
const DER_TAG_MORE: u8 = 0x80;
/// BER's indefinite length, which PKCS#12 writers such as Java's and
/// Windows' use and OpenSSL reads in keys too.
const DER_INDEFINITE: u8 = 0x80;
/// BER's end-of-contents octets, which close an indefinite length.
const DER_END_OF_CONTENTS: [u8; 2] = [0, 0];
/// An OCTET STRING in either BER form: primitive, or constructed from
/// OCTET STRING segments.
const DER_OCTET_STRINGS: [u8; 2] = [DER_OCTET_STRING, DER_OCTET_STRING | DER_CONSTRUCTED];

/// `pkcs7-data` (1.2.840.113549.1.7.1) and `pkcs7-signedData`
/// (1.2.840.113549.1.7.2): a PKCS#12 PFX's `authSafe` content type.
const OID_PKCS7_DATA: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
const OID_PKCS7_SIGNED_DATA: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
/// The password-based encryption arcs an `EncryptedPrivateKeyInfo`'s
/// algorithm sits under: PKCS#5 (1.2.840.113549.1.5, PBES2 and PBES1) and
/// PKCS#12 (1.2.840.113549.1.12.1).
const OID_ARCS_PBE: [&[u8]; 2] = [
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05],
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x0c, 0x01],
];
/// A PKCS#1 `RSAPrivateKey`'s INTEGERs: version, modulus, public and
/// private exponents, two primes, two exponents, coefficient. A
/// multi-prime key (version 1) follows them with `otherPrimeInfos`.
const PKCS1_INTEGERS: usize = 9;
/// The shortest INTEGER contents a DSA key's p (512 bits) and q (160
/// bits) can have.
const DSA_P_MIN: usize = 64;
const DSA_Q_MIN: usize = 20;
/// The most content octets a traditional key's version INTEGER has:
/// OpenSSL reads it into an int32 and checks no value but multi-prime
/// RSA's [`PKCS1_MULTI_PRIME`].
const KEY_VERSION_MAX: usize = 4;
/// The PKCS#1 version that makes a key multi-prime, so that OpenSSL
/// requires `otherPrimeInfos`.
const PKCS1_MULTI_PRIME: [u8; 1] = [1];

/// A tag read from the bytes at an offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagRead {
    /// The tag, as its single-octet spelling, and where its octets end.
    Tag(u8, usize),
    /// The bytes end inside the tag.
    Truncated,
    /// A tag number of 31 or more, which no recognized structure uses.
    Unused,
}

/// The tag at `at` in `head`. A tag number under 31 written in the
/// multi-byte form, which X.690 forbids but OpenSSL reads, with or without
/// leading zero octets, is the single-octet tag it spells, in any class:
/// `3f 10` and `3f 80 10` are SEQUENCE, as `30` is. A zero octet adds
/// nothing, so a run of them is read to its end, never past `head`; the
/// first octet that makes the number 31 or more ends the read.
fn der_tag(head: &[u8], at: usize) -> TagRead {
    let Some(&first) = head.get(at) else {
        return TagRead::Truncated;
    };
    if first & DER_HIGH_TAG != DER_HIGH_TAG {
        return TagRead::Tag(first, at + 1);
    }
    let mut number = 0;
    let mut pos = at + 1;
    loop {
        // A nonzero number followed by another octet is 128 or more.
        if number != 0 {
            return TagRead::Unused;
        }
        let Some(&octet) = head.get(pos) else {
            return TagRead::Truncated;
        };
        pos += 1;
        number = octet & !DER_TAG_MORE;
        if number >= DER_HIGH_TAG {
            return TagRead::Unused;
        }
        if octet & DER_TAG_MORE == 0 {
            return TagRead::Tag((first & DER_TAG_FORM) | number, pos);
        }
    }
}

/// Whether `head`, a file's first bytes, can open the SEQUENCE every
/// structure [`der_credential`] recognizes opens with: its tag, in either
/// spelling [`der_tag`] reads, is SEQUENCE, or `head` ends inside a
/// multi-byte universal constructed tag that may still spell it. The read
/// gate sniffs a file's first [`KEYTAB_HEADER_LEN`] bytes with this before
/// it reads [`DER_HEAD_MAX`], and [`der_credential`] starts with it, so a
/// file the classifier would name never passes the sniff.
fn opens_der_sequence(head: &[u8]) -> bool {
    match der_tag(head, 0) {
        TagRead::Tag(tag, _) => tag == DER_SEQUENCE,
        TagRead::Truncated => head
            .first()
            .is_some_and(|first| first & DER_TAG_FORM == DER_SEQUENCE & DER_TAG_FORM),
        TagRead::Unused => false,
    }
}

/// Why a header, or the end of an element, was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unread {
    /// `head` ends first; the bytes after it may complete it.
    Cut,
    /// The bytes are not an element the recognized structures use.
    Invalid,
}

/// A DER or BER element header: its tag, where its content starts and
/// where it ends, `None` for an indefinite length.
#[derive(Debug, Clone, Copy)]
struct DerHeader {
    tag: u8,
    start: usize,
    end: Option<usize>,
}

impl DerHeader {
    /// The element's contents, to read its elements from.
    fn contents(self) -> Contents {
        Contents {
            at: self.start,
            end: self.end,
        }
    }
}

/// The header at `at` in `head`, or why not: [`Unread::Cut`] where `head`
/// ends inside it, [`Unread::Invalid`] where it is not one the recognized
/// structures use. Reads only the header's
/// own bytes, so content past `head` costs nothing. A long-form length
/// may carry leading zero octets, as BER allows; their count is bounded
/// by the length octet (127 at most) and the value by checked arithmetic,
/// never by how many octets spell it. An indefinite length is taken on a
/// constructed tag only, as BER allows.
fn der_header(head: &[u8], at: usize) -> Result<DerHeader, Unread> {
    let (tag, at) = match der_tag(head, at) {
        TagRead::Tag(tag, at) => (tag, at),
        TagRead::Truncated => return Err(Unread::Cut),
        TagRead::Unused => return Err(Unread::Invalid),
    };
    let first = *head.get(at).ok_or(Unread::Cut)?;
    let after = at + 1;
    if first == DER_INDEFINITE {
        return if tag & DER_CONSTRUCTED != 0 {
            Ok(DerHeader {
                tag,
                start: after,
                end: None,
            })
        } else {
            Err(Unread::Invalid)
        };
    }
    let (len, start) = if first < DER_INDEFINITE {
        (usize::from(first), after)
    } else {
        let start = after
            .checked_add(usize::from(first & !DER_INDEFINITE))
            .ok_or(Unread::Invalid)?;
        let len = head
            .get(after..start)
            .ok_or(Unread::Cut)?
            .iter()
            .try_fold(0usize, |acc, b| {
                acc.checked_mul(256)?.checked_add(usize::from(*b))
            })
            .ok_or(Unread::Invalid)?;
        (len, start)
    };
    Ok(DerHeader {
        tag,
        start,
        end: Some(start.checked_add(len).ok_or(Unread::Invalid)?),
    })
}

/// Where the element `h` opens ends. A definite length says so, and its
/// content need not be in `head`. An indefinite one is walked to its
/// end-of-contents octets within `head`, [`Unread::Cut`] where `head`
/// ends first: definite elements inside are stepped over by their
/// lengths, and indefinite ones raise a depth count, so the walk keeps no
/// stack, never recurses, and moves forward at least two bytes a step.
fn element_end(head: &[u8], h: DerHeader) -> Result<usize, Unread> {
    if let Some(end) = h.end {
        return Ok(end);
    }
    let mut at = h.start;
    let mut depth = 1usize;
    loop {
        let eoc = at
            .checked_add(DER_END_OF_CONTENTS.len())
            .ok_or(Unread::Invalid)?;
        if head.get(at..eoc).ok_or(Unread::Cut)? == DER_END_OF_CONTENTS {
            at = eoc;
            depth -= 1;
            if depth == 0 {
                return Ok(at);
            }
            continue;
        }
        let inner = der_header(head, at)?;
        match inner.end {
            Some(end) => at = end,
            None => {
                depth += 1;
                at = inner.start;
            }
        }
    }
}

/// How reading a structure's trailing element ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// The element is read, and the contents go on after it.
    Read,
    /// `head` ends inside the element or its header, so nothing more can
    /// be read: the structure stands on what was read before it.
    Cut,
}

/// A constructed element's contents as they are read: where the next
/// element starts, and where they end, `None` for indefinite contents,
/// which end at their end-of-contents octets.
#[derive(Debug, Clone, Copy)]
struct Contents {
    at: usize,
    end: Option<usize>,
}

impl Contents {
    /// Whether every element is read: the definite end is reached, or the
    /// end-of-contents octets are next.
    fn done(&self, head: &[u8]) -> bool {
        match self.end {
            Some(end) => self.at >= end,
            None => {
                self.at
                    .checked_add(DER_END_OF_CONTENTS.len())
                    .and_then(|eoc| head.get(self.at..eoc))
                    == Some(DER_END_OF_CONTENTS.as_slice())
            }
        }
    }

    /// The next element's header, where its tag is one of `tags` and a
    /// definite length ends within the contents; nothing moves.
    fn peek(&self, head: &[u8], tags: &[u8]) -> Option<DerHeader> {
        if self.done(head) {
            return None;
        }
        let h = der_header(head, self.at).ok()?;
        let fits = self
            .end
            .is_none_or(|limit| h.end.unwrap_or(h.start) <= limit);
        (tags.contains(&h.tag) && fits).then_some(h)
    }

    /// The next element's header, as [`Self::peek`], then moves past it.
    fn next(&mut self, head: &[u8], tags: &[u8]) -> Option<DerHeader> {
        let h = self.peek(head, tags)?;
        let end = element_end(head, h).ok()?;
        if self.end.is_some_and(|limit| end > limit) {
            return None;
        }
        self.at = end;
        Some(h)
    }

    /// The next element, as [`Self::next`], where everything from it on
    /// may be opaque content OpenSSL reads whatever its length: where `head`
    /// ends inside its header or before its end, that is [`Tail::Cut`], not
    /// a mismatch. A caller that needs the header peeks it first.
    fn next_tail(&mut self, head: &[u8], tags: &[u8]) -> Option<Tail> {
        if self.cut(head) {
            return Some(Tail::Cut);
        }
        let h = self.peek(head, tags)?;
        match element_end(head, h) {
            Ok(end) if self.end.is_none_or(|limit| end <= limit) => {
                self.at = end;
                Some(Tail::Read)
            }
            Ok(_) | Err(Unread::Invalid) => None,
            Err(Unread::Cut) => Some(Tail::Cut),
        }
    }

    /// Whether `head` ends before the next header or the end-of-contents
    /// octets are whole, so whatever follows is past the prefix.
    fn cut(&self, head: &[u8]) -> bool {
        !self.done(head) && matches!(der_header(head, self.at), Err(Unread::Cut))
    }

    /// Whether nothing follows what was read, as far as `head` shows:
    /// [`Self::done`] or [`Self::cut`].
    fn ends(&self, head: &[u8]) -> bool {
        self.done(head) || self.cut(head)
    }

    /// The next element as a traditional key's version: an INTEGER of at
    /// most [`KEY_VERSION_MAX`] octets, any value, empty (`02 00`)
    /// included, which OpenSSL reads as 0; then moves past it.
    fn next_key_version<'h>(&mut self, head: &'h [u8]) -> Option<&'h [u8]> {
        let version = self.next_bytes(head, DER_INTEGER)?;
        (version.len() <= KEY_VERSION_MAX).then_some(version)
    }

    /// The next element's content, a primitive with `tag` whose content
    /// is in `head`, then moves past it.
    fn next_bytes<'h>(&mut self, head: &'h [u8], tag: u8) -> Option<&'h [u8]> {
        let h = self.next(head, &[tag])?;
        head.get(h.start..h.end?)
    }

    /// The next INTEGER's content length, then moves past it.
    fn next_integer_len(&mut self, head: &[u8]) -> Option<usize> {
        let h = self.next(head, &[DER_INTEGER])?;
        Some(h.end? - h.start)
    }
}

/// The credential a payload is by the DER or BER structure at its start,
/// read from `head`, its first [`DER_HEAD_MAX`] bytes or all of it:
///
/// - a PKCS#8 `PrivateKeyInfo`: SEQUENCE { INTEGER 0 or 1,
///   AlgorithmIdentifier SEQUENCE { OID, ... }, OCTET STRING, ... };
/// - a PKCS#8 `EncryptedPrivateKeyInfo`: SEQUENCE { SEQUENCE { a PKCS#5
///   or PKCS#12 encryption OID, ... }, OCTET STRING } and nothing after;
/// - a PKCS#1 `RSAPrivateKey`: SEQUENCE { version, eight more INTEGERs,
///   optional `otherPrimeInfos` SEQUENCE { SEQUENCE { INTEGER, ... }, ... }
///   } and nothing after, `otherPrimeInfos` required under version 1;
/// - an OpenSSL traditional DSA key ([`dsa`]): SEQUENCE { version, five
///   INTEGERs sized as p, q, g, y and x } and nothing after;
/// - a SEC1 `ECPrivateKey`: SEQUENCE { version, OCTET STRING, optional
///   `[0]`, optional `[1]` } and nothing after;
///
/// each a [`MachineStateMember::PrivateKeyFile`], or a PKCS#12 PFX:
/// SEQUENCE { INTEGER, ContentInfo SEQUENCE { `pkcs7-data` or
/// `pkcs7-signedData` OID, ... }, ... }, a
/// [`MachineStateMember::Pkcs12Archive`] whatever it holds.
///
/// A key's version is any INTEGER of at most [`KEY_VERSION_MAX`] octets,
/// empty included, as OpenSSL reads it, and a PFX's any INTEGER: the rest
/// of the structure identifies each. "Nothing after" holds within `head`:
/// once the elements that identify a structure are read, what follows is
/// opaque content OpenSSL reads whatever its length (PKCS#8 parameters,
/// the encrypted data, the SEC1 private key and the fields after it), and
/// an end past `head` is not looked for ([`Tail`]).
///
/// Every BER spelling OpenSSL reads is read alike: indefinite lengths at
/// any level, a constructed OCTET STRING, long-form lengths with leading
/// zero octets ([`der_header`]) and multi-byte spellings of low tag
/// numbers ([`der_tag`]). A certificate, CRL or `SubjectPublicKeyInfo`
/// opens its SEQUENCE with another SEQUENCE whose first element is not an
/// OID, or follows the AlgorithmIdentifier with a BIT STRING, so none is
/// a candidate. Only headers and the small INTEGER and OID values are
/// read; lengths are checked against each other, never used to allocate,
/// and nothing recurses.
pub fn der_credential(head: &[u8]) -> Option<MachineStateMember> {
    // The read gate's sniff, so the two agree; past it, a whole outer
    // header is a SEQUENCE.
    if !opens_der_sequence(head) {
        return None;
    }
    let contents = der_header(head, 0).ok()?.contents();
    if pfx(head, contents).is_some() {
        return Some(MachineStateMember::Pkcs12Archive);
    }
    pkcs8(head, contents)
        .or_else(|| encrypted_pkcs8(head, contents))
        .or_else(|| pkcs1(head, contents))
        .or_else(|| dsa(head, contents))
        .or_else(|| sec1(head, contents))
        .map(|()| MachineStateMember::PrivateKeyFile)
}

/// A PKCS#8 `PrivateKeyInfo` or `OneAsymmetricKey` in `c`. Where the
/// AlgorithmIdentifier's parameters (explicit curve parameters hold OCTET
/// STRINGs) end past `head`, its OID is enough.
fn pkcs8(head: &[u8], mut c: Contents) -> Option<()> {
    let version = c.next_bytes(head, DER_INTEGER)?;
    if version != [0] && version != [1] {
        return None;
    }
    let alg = c.peek(head, &[DER_SEQUENCE])?;
    alg.contents().peek(head, &[DER_OID])?;
    if c.next_tail(head, &[DER_SEQUENCE])? == Tail::Cut {
        return Some(());
    }
    (c.peek(head, &DER_OCTET_STRINGS).is_some() || c.cut(head)).then_some(())
}

/// A PKCS#8 `EncryptedPrivateKeyInfo` in `c`, identified by its
/// encryption OID. Only opaque content follows it, the parameters' salt
/// and IV and the encrypted data: where `head` ends inside them, what was
/// read is enough.
fn encrypted_pkcs8(head: &[u8], mut c: Contents) -> Option<()> {
    let alg = c.peek(head, &[DER_SEQUENCE])?;
    let oid = alg.contents().next_bytes(head, DER_OID)?;
    if !OID_ARCS_PBE
        .iter()
        .any(|arc| oid.len() > arc.len() && oid.starts_with(arc))
    {
        return None;
    }
    for tags in [&[DER_SEQUENCE][..], &DER_OCTET_STRINGS] {
        if c.next_tail(head, tags)? == Tail::Cut {
            return Some(());
        }
    }
    c.ends(head).then_some(())
}

/// A PKCS#1 `RSAPrivateKey` in `c`: nine INTEGERs, then, multi-prime (RFC
/// 8017 A.1.2), `otherPrimeInfos`, a SEQUENCE of SEQUENCEs of INTEGERs;
/// the first is checked. OpenSSL requires `otherPrimeInfos` under version
/// 1, reads it under any other version that has it, and checks no other
/// version value.
fn pkcs1(head: &[u8], mut c: Contents) -> Option<()> {
    let multi_prime = c.next_key_version(head)? == PKCS1_MULTI_PRIME;
    for _ in 1..PKCS1_INTEGERS {
        c.next(head, &[DER_INTEGER])?;
    }
    if multi_prime || c.peek(head, &[DER_SEQUENCE]).is_some() {
        let others = c.next(head, &[DER_SEQUENCE])?;
        let first = others.contents().peek(head, &[DER_SEQUENCE])?;
        first.contents().peek(head, &[DER_INTEGER])?;
    }
    c.done(head).then_some(())
}

/// An OpenSSL traditional DSA private key in `c`: SEQUENCE { version, p,
/// q, g, y, x } and nothing after, the version any INTEGER
/// [`Contents::next_key_version`] takes. A SEQUENCE of six INTEGERs could
/// open other ASN.1 too, so the lengths must be a DSA key's as well: p
/// at least 512 bits, q at least 160 bits and shorter than p, g and y no
/// longer than p, x no longer than q. Six INTEGERs from another schema
/// that happen to fit are still withheld; the cost is a provisioning step
/// for a file that was not a key, never a key that ships.
fn dsa(head: &[u8], mut c: Contents) -> Option<()> {
    c.next_key_version(head)?;
    let p = c.next_integer_len(head)?;
    let q = c.next_integer_len(head)?;
    let g = c.next_integer_len(head)?;
    let y = c.next_integer_len(head)?;
    let x = c.next_integer_len(head)?;
    let sized = p >= DSA_P_MIN && (DSA_Q_MIN..p).contains(&q) && g <= p && y <= p && x <= q;
    (sized && c.done(head)).then_some(())
}

/// A SEC1 `ECPrivateKey` in `c`, its version any INTEGER
/// [`Contents::next_key_version`] takes, identified by the private key
/// OCTET STRING's header. Only opaque content follows: where `head` ends
/// inside it, `[0]` or `[1]`, what was read is enough.
fn sec1(head: &[u8], mut c: Contents) -> Option<()> {
    c.next_key_version(head)?;
    c.peek(head, &DER_OCTET_STRINGS)?;
    if c.next_tail(head, &DER_OCTET_STRINGS)? == Tail::Cut {
        return Some(());
    }
    for tag in [DER_CONTEXT_0, DER_CONTEXT_1] {
        if c.peek(head, &[tag]).is_some() && c.next_tail(head, &[tag])? == Tail::Cut {
            return Some(());
        }
    }
    c.ends(head).then_some(())
}

/// A PKCS#12 PFX in `c`: its version is any INTEGER, which OpenSSL does
/// not check, and only the ContentInfo's header and OID are read, so an
/// authSafe that ends past `head` is no matter.
fn pfx(head: &[u8], mut c: Contents) -> Option<()> {
    c.next(head, &[DER_INTEGER])?;
    let content_info = c.peek(head, &[DER_SEQUENCE])?;
    let oid = content_info.contents().next_bytes(head, DER_OID)?;
    (oid == OID_PKCS7_DATA || oid == OID_PKCS7_SIGNED_DATA).then_some(())
}

/// Finds a PEM private key anywhere in a byte stream fed to it a buffer at
/// a time; its state carries across buffers, so a block split between two
/// is still one block.
///
/// Two readers run over every byte. The first looks for a
/// `-----BEGIN <label>-----` marker whose label ends with `PRIVATE KEY`
/// (plain, encrypted, RSA, EC, DSA and OpenSSH keys alike) or is OpenPGP
/// secret key armor ([`PGP_PRIVATE_KEY_LABELS`]), at any
/// position in a line and whatever came before it, so no earlier text can
/// hide a later marker. Each such marker starts a fresh [`KeyBody`], which
/// reads what follows as a PEM body and counts its key material. A body
/// holding [`KEY_MATERIAL_MIN`] base64 characters is a key, however it
/// ends: at its `END` line, at another marker, at text that is not body,
/// or at the end of the stream, so a cut-off key is a key. One that a
/// private-key `END` marker closes is a key from
/// [`CLOSED_KEY_MATERIAL_MIN`] characters, the smallest whole key. A marker
/// followed by anything else, such as a delimiter quoted in JSON, source
/// code, a binary or prose, is not. A certificate, CRL or parameters
/// block is never a candidate.
#[derive(Debug, Default)]
pub struct PemKeyFinder {
    begin: BeginScan,
    body: Option<KeyBody>,
    found: bool,
}

/// Where the `BEGIN` reader is in the stream.
#[derive(Debug)]
enum BeginScan {
    /// How many bytes of [`PEM_BEGIN`] match.
    Seek(usize),
    /// Reading a `BEGIN` marker's label, and the dashes that close it.
    Label(LabelRead),
}

impl Default for BeginScan {
    fn default() -> Self {
        Self::Seek(0)
    }
}

/// A PEM label being read, up to the dashes that close it.
#[derive(Debug, Default)]
struct LabelRead {
    label: Vec<u8>,
    dashes: usize,
}

/// What one more byte did to a [`LabelRead`].
enum LabelStep {
    More,
    /// The closing dashes: the label is complete.
    Closed,
    /// A byte no label holds.
    Invalid,
}

impl LabelRead {
    fn step(&mut self, b: u8) -> LabelStep {
        if b == b'-' {
            self.dashes += 1;
            return if self.dashes == PEM_DASH_RUN {
                LabelStep::Closed
            } else {
                LabelStep::More
            };
        }
        let label_byte = b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ';
        if self.dashes > 0 || !label_byte || self.label.len() == PEM_LABEL_MAX {
            return LabelStep::Invalid;
        }
        self.label.push(b);
        LabelStep::More
    }

    fn is_private_key(&self) -> bool {
        self.armor().is_some()
    }

    fn armor(&self) -> Option<KeyArmor> {
        KeyArmor::of(&self.label)
    }
}

impl PemKeyFinder {
    /// Feeds the next bytes of the stream; true once a private key has
    /// been found.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        let mut rest = bytes;
        while !self.found && !rest.is_empty() {
            // Outside any body and any marker, skip to the next dash.
            if self.body.is_none() && matches!(self.begin, BeginScan::Seek(0)) {
                match rest.iter().position(|&b| b == b'-') {
                    Some(at) => rest = &rest[at..],
                    None => break,
                }
            }
            self.step(rest[0]);
            rest = &rest[1..];
        }
        self.found
    }

    /// Whether the stream held a private key, the stream having ended:
    /// a body still open at the end is a cut-off key when it holds enough
    /// key material, its last line included.
    pub fn finish(&self) -> bool {
        self.found || self.body.as_ref().is_some_and(KeyBody::is_key_at_end)
    }

    fn step(&mut self, b: u8) {
        if let Some(body) = &mut self.body {
            match body.step(b) {
                BodyStep::More => {}
                BodyStep::Key => {
                    self.found = true;
                    return;
                }
                BodyStep::Ended => self.body = None,
            }
        }
        if let Some(armor) = self.begin_step(b) {
            self.body = Some(KeyBody::new(armor));
        }
    }

    /// Feeds `b` to the `BEGIN` reader; the kind of block when it closed
    /// a private-key marker.
    fn begin_step(&mut self, b: u8) -> Option<KeyArmor> {
        let begin = PEM_BEGIN.as_bytes();
        let (next, opened) = match std::mem::take(&mut self.begin) {
            BeginScan::Seek(k) => (marker_step(begin, k, b), None),
            BeginScan::Label(mut read) => match read.step(b) {
                LabelStep::More => {
                    self.begin = BeginScan::Label(read);
                    return None;
                }
                // The closing dashes may open the next marker.
                LabelStep::Closed => (PEM_DASH_RUN, read.armor()),
                LabelStep::Invalid => (marker_step(begin, 0, b), None),
            },
        };
        self.begin = if next == begin.len() {
            BeginScan::Label(LabelRead::default())
        } else {
            BeginScan::Seek(next)
        };
        opened
    }
}

/// How many bytes of `marker` match after `b`, when `k` matched before.
/// Both markers are a run of dashes then letters, so after a mismatch the
/// only part that can still match is that run.
fn marker_step(marker: &[u8], k: usize, b: u8) -> usize {
    if marker[k] == b {
        k + 1
    } else if b == b'-' && k == PEM_DASH_RUN {
        PEM_DASH_RUN
    } else {
        usize::from(b == b'-')
    }
}

fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// The text after a private-key `BEGIN` marker, read as a PEM body in
/// constant memory.
///
/// A body is lines. A line ends at a line feed or carriage return, at an
/// escaped one (`\n`, `\r`, `\u000a`), or where one quoted string ends and
/// the next begins, as in a JSON array of lines. Escapes are decoded
/// first (`\n`, `\r`, `\t`, `\f`, `\v`, `\/`, escaped quotes, `\uXXXX`,
/// and runs of backslashes, so a doubly escaped string reads the same),
/// and every byte at or below ASCII space other than a line end is
/// whitespace, as OpenSSL strips it. Each line is:
///
/// - a lead: whitespace, one opening quote, `#` comment marks;
/// - then nothing, base64, or, before any key line, an RFC 1421 header
///   (`Proc-Type: 4,ENCRYPTED`, `DEK-Info: AES-256-CBC,...`), or in an
///   OpenPGP block an armor header, whose value is any text to the line's
///   end (`Version: GnuPG v2`, `Comment: Alice <alice@example.org>`); the
///   `=` checksum line is base64;
/// - then whitespace, and after a closing quote one `,`, `+` or `;`, as a
///   string list or concatenation writes it.
///
/// Any other byte ends the body. A dash may start the `END` marker
/// ([`EndRead`]), which ends it too, judged by a lower minimum. A line that
/// is one run of base64 counts its characters as key material; a run of
/// 64 base64 characters counts anywhere, so a key whose lines were joined
/// by spaces or not at all is still a key. A line of several words counts
/// for nothing, and neither does text on the marker's own line short of
/// such a run, so prose and quoted delimiters never add up to a key. Only
/// at an `END` marker does the last run before it count too, which finds a
/// short key written on the markers' line.
#[derive(Debug)]
struct KeyBody {
    /// Base64 characters on the key lines so far.
    material: usize,
    /// The base64 characters in the current run.
    run: usize,
    /// Still on the `BEGIN` marker's own line, whose text is not a key
    /// line.
    begin_line: bool,
    /// No line with content yet: an RFC 1421 header line may come.
    headers_open: bool,
    /// What the current line adds to `material` when it ends, once its
    /// content is over.
    line_material: usize,
    escape: Escape,
    line: Line,
    /// Reading what may be the `END` marker, from a dash on.
    end: Option<EndRead>,
    /// The block's kind: an OpenPGP armor header's value is free text to
    /// the line's end, where an RFC 1421 header's is a word list.
    armor: KeyArmor,
}

/// A [`KeyBody`]'s text from a dash that ended its content: perhaps the
/// `-----END <label>-----` marker that closes it.
#[derive(Debug)]
struct EndRead {
    /// The body's key material at the dash, the last run before it
    /// included.
    material: usize,
    /// How many bytes of [`PEM_END`] match.
    matched: usize,
    label: LabelRead,
}

impl EndRead {
    /// Reads `b` as raw bytes, escapes not decoded. A complete private-key
    /// `END` marker closes a key from [`CLOSED_KEY_MATERIAL_MIN`]; any
    /// other text ends the body.
    fn step(&mut self, b: u8) -> BodyStep {
        let marker = PEM_END.as_bytes();
        if self.matched < marker.len() {
            if marker[self.matched] != b {
                return BodyStep::Ended;
            }
            self.matched += 1;
            return BodyStep::More;
        }
        match self.label.step(b) {
            LabelStep::More => BodyStep::More,
            LabelStep::Closed
                if self.label.is_private_key() && self.material >= CLOSED_KEY_MATERIAL_MIN =>
            {
                BodyStep::Key
            }
            LabelStep::Closed | LabelStep::Invalid => BodyStep::Ended,
        }
    }
}

impl KeyBody {
    fn new(armor: KeyArmor) -> Self {
        Self {
            armor,
            material: 0,
            run: 0,
            begin_line: true,
            headers_open: true,
            line_material: 0,
            end: None,
            escape: Escape::None,
            line: Line::Content {
                clean: false,
                space: false,
                header: Header::No,
            },
        }
    }
}

/// Where a [`KeyBody`] is in an escape.
#[derive(Debug, Clone, Copy)]
enum Escape {
    None,
    /// After one or more backslashes.
    Backslash,
    /// After `\u`: how many hex digits have been read, and their value.
    Unicode {
        digits: u8,
        value: u32,
    },
}

/// Where a [`KeyBody`] is in a line.
#[derive(Debug, Clone, Copy)]
enum Line {
    /// Before the line's content. `quoted` once an opening quote was read.
    Lead { quoted: bool },
    /// In the line's content. `clean` while the content is one run of
    /// base64 from the lead on; `space` after whitespace inside it.
    Content {
        clean: bool,
        space: bool,
        header: Header,
    },
    /// After a closing quote. `sep` once a separator was read.
    Trail { sep: bool },
}

/// Whether a line's content may be an RFC 1421 header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Header {
    /// Letters, digits and dashes from the lead on: a header name so far.
    Name,
    /// After the name's colon.
    Value,
    No,
}

/// One body symbol, its escape decoded.
#[derive(Debug, Clone, Copy)]
enum Sym {
    Break,
    Space,
    Quote,
    Byte(u8),
}

/// What one byte did to a [`KeyBody`].
enum BodyStep {
    More,
    /// The body holds a key.
    Key,
    /// A byte no body holds: the body is over and was not a key.
    Ended,
}

impl Sym {
    fn of(b: u8) -> Self {
        match b {
            b'\n' | b'\r' => Self::Break,
            b'"' | b'\'' | b'`' => Self::Quote,
            0..=b' ' => Self::Space,
            _ => Self::Byte(b),
        }
    }
}

impl KeyBody {
    fn step(&mut self, b: u8) -> BodyStep {
        if let Some(end) = &mut self.end {
            return end.step(b);
        }
        match self.unescape(b) {
            Some(Some(sym)) => self.read(sym),
            Some(None) => BodyStep::More,
            None => BodyStep::Ended,
        }
    }

    /// The symbol `b` completes: `Some(None)` inside an escape, `None`
    /// for an escape no body holds.
    fn unescape(&mut self, b: u8) -> Option<Option<Sym>> {
        let sym = match self.escape {
            Escape::None if b == b'\\' => {
                self.escape = Escape::Backslash;
                return Some(None);
            }
            Escape::None => Sym::of(b),
            Escape::Backslash => {
                self.escape = Escape::None;
                match b {
                    b'\\' => {
                        self.escape = Escape::Backslash;
                        return Some(None);
                    }
                    b'u' => {
                        self.escape = Escape::Unicode {
                            digits: 0,
                            value: 0,
                        };
                        return Some(None);
                    }
                    b'n' | b'r' | b'\n' | b'\r' => Sym::Break,
                    b't' | b'f' | b'v' => Sym::Space,
                    b'/' | b'"' | b'\'' | b'`' => Sym::of(b),
                    _ => return None,
                }
            }
            Escape::Unicode { digits, value } => {
                self.escape = Escape::None;
                let digit = char::from(b).to_digit(16)?;
                let value = value * 16 + digit;
                if digits + 1 < UNICODE_ESCAPE_DIGITS {
                    self.escape = Escape::Unicode {
                        digits: digits + 1,
                        value,
                    };
                    return Some(None);
                }
                match u8::try_from(value) {
                    Ok(v) if v.is_ascii() && v != b'\\' => Sym::of(v),
                    _ => return None,
                }
            }
        };
        Some(Some(sym))
    }

    fn read(&mut self, sym: Sym) -> BodyStep {
        if let Sym::Break = sym {
            return self.end_line(Line::Lead { quoted: false });
        }
        match self.line {
            Line::Lead { quoted } => match sym {
                Sym::Space | Sym::Byte(b'#') => BodyStep::More,
                Sym::Quote if !quoted => {
                    self.line = Line::Lead { quoted: true };
                    BodyStep::More
                }
                // An empty string.
                Sym::Quote => self.close_content(),
                Sym::Byte(b) => {
                    let name = self.headers_open && b.is_ascii_alphanumeric();
                    self.line = Line::Content {
                        clean: true,
                        space: false,
                        header: if name { Header::Name } else { Header::No },
                    };
                    self.content(b)
                }
                Sym::Break => unreachable!("handled above"),
            },
            Line::Content { header, .. } => match sym {
                Sym::Space => {
                    if let Line::Content { space, header, .. } = &mut self.line {
                        *space = true;
                        if *header == Header::Name {
                            *header = Header::No;
                        }
                    }
                    BodyStep::More
                }
                Sym::Quote if header != Header::Value => self.close_content(),
                // An armor header's value is free text, quotes included.
                Sym::Quote if self.armor == KeyArmor::Pgp => BodyStep::More,
                Sym::Quote => BodyStep::Ended,
                Sym::Byte(b) => self.content(b),
                Sym::Break => unreachable!("handled above"),
            },
            Line::Trail { sep } => match sym {
                Sym::Space => BodyStep::More,
                // The next quoted string: a new line.
                Sym::Quote => self.end_line(Line::Lead { quoted: true }),
                Sym::Byte(b',' | b'+' | b';') if !sep => {
                    self.line = Line::Trail { sep: true };
                    BodyStep::More
                }
                Sym::Byte(_) => BodyStep::Ended,
                Sym::Break => unreachable!("handled above"),
            },
        }
    }

    /// A byte of the current line's content.
    fn content(&mut self, b: u8) -> BodyStep {
        let Line::Content {
            clean,
            space,
            header,
        } = &mut self.line
        else {
            unreachable!("called in a line's content");
        };
        if *header == Header::Value {
            return if self.armor == KeyArmor::Pgp
                || b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b',')
            {
                BodyStep::More
            } else {
                BodyStep::Ended
            };
        }
        if is_base64_byte(b) {
            if *space {
                // Whitespace inside the line: words, not one run.
                *clean = false;
                *space = false;
                self.run = 0;
            }
            if *header == Header::Name && !b.is_ascii_alphanumeric() {
                *header = Header::No;
            }
            self.run = self.run.saturating_add(1);
            return if self.run >= KEY_MATERIAL_MIN {
                BodyStep::Key
            } else {
                BodyStep::More
            };
        }
        match (b, *header) {
            (b'-', Header::Name) => {
                *clean = false;
                self.run = 0;
                BodyStep::More
            }
            (b':', Header::Name) => {
                *header = Header::Value;
                BodyStep::More
            }
            (b'-', _) => {
                self.end = Some(EndRead {
                    material: self.material.saturating_add(self.line_adds()).max(self.run),
                    matched: 1,
                    label: LabelRead::default(),
                });
                BodyStep::More
            }
            _ => BodyStep::Ended,
        }
    }

    /// What the current line adds to the key material when it ends.
    fn line_adds(&self) -> usize {
        match self.line {
            Line::Lead { .. } => 0,
            Line::Content { clean, header, .. } => {
                if clean && !self.begin_line && header != Header::Value {
                    self.run
                } else {
                    0
                }
            }
            Line::Trail { .. } => self.line_material,
        }
    }

    /// The line's content is over at a closing quote.
    fn close_content(&mut self) -> BodyStep {
        self.line_material = self.line_adds();
        self.note_content();
        self.line = Line::Trail { sep: false };
        BodyStep::More
    }

    /// A line with content other than a header closes the header block.
    fn note_content(&mut self) {
        if let Line::Content { header, .. } = self.line
            && header != Header::Value
            && !self.begin_line
        {
            self.headers_open = false;
        }
    }

    /// The current line ends; `next` is where the next one starts.
    fn end_line(&mut self, next: Line) -> BodyStep {
        self.material = self.material.saturating_add(self.line_adds());
        self.note_content();
        self.begin_line = false;
        self.run = 0;
        self.line_material = 0;
        self.line = next;
        if self.material >= KEY_MATERIAL_MIN {
            BodyStep::Key
        } else {
            BodyStep::More
        }
    }

    /// Whether the body is a key, the stream ending here: its last line
    /// counts as ended, and an `END` marker cut off closes nothing.
    fn is_key_at_end(&self) -> bool {
        let material = match &self.end {
            Some(end) => end.material,
            None => self.material.saturating_add(self.line_adds()),
        };
        material >= KEY_MATERIAL_MIN
    }
}

/// The label of a `-----BEGIN <label>-----` or `-----END <label>-----`
/// line, by `marker`.
fn pem_label<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.trim()
        .strip_prefix(marker)?
        .strip_suffix(PEM_DASHES)
        .filter(|label| !label.is_empty())
}

// ---------------------------------------------------------------------------
// The read gate
// ---------------------------------------------------------------------------

use crate::traits::executor::{
    ExecResult, Executor, FileKind, FileMagic, FileMetadata, FinalLink, HostRead,
    READ_FILE_SIZE_CAP, read_capped,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// How many directories deep the screen follows a withheld rule's tree,
/// directory links included, before it gives up on establishing the
/// boundary ([`ScreenGapCause::TooDeep`]). Far deeper than any tool
/// writes its keys.
const SCREEN_MAX_DEPTH: usize = 32;

/// How many directory entries one screen build examines before it gives
/// up ([`ScreenGapCause::TooManyEntries`]): a link from a member
/// directory to `/` must fail fast, not walk the filesystem.
const SCREEN_MAX_ENTRIES: usize = 1 << 16;

/// What the gate says of a path, before opening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screened {
    /// A withheld member by its path, the path it resolves to, or its
    /// inode. Never opened.
    Withheld(MachineStateMember),
    /// A carriable member by its own path. Read like any file.
    Carriable(CarriableMember),
    /// Another name for a carriable member: a path that is not the
    /// member's own but resolves to it, through a link at the path, a
    /// chain of links, or a directory link above it. Only the member's own
    /// path may carry the member's content, so the gate refuses the read
    /// as that member, unopened ([`refusal`]), and every collector that
    /// reads through the gate treats the alias as it treats a withheld
    /// member's. A collector that records a row at the member's own path
    /// reads that path instead.
    CarriableAlias(CarriableMember),
    /// Not a member by path, alias or inode.
    Ordinary,
}

/// Why a collector reads the host without the gate. Each variant is one
/// reviewed exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenBypass {
    /// The subscription inspector's reads of `/etc/pki/entitlement/` and
    /// `/etc/pki/consumer/cert.pem`, which `--preserve subscription
    /// --ack-sensitive` stores in its own section on purpose. That section
    /// is outside snapshot validation.
    SubscriptionSection,
}

/// The `(dev, ino)` of every host file the withheld rules' `Exact`, `Glob`
/// and `Prefix` patterns match, with its member, and the identity of each
/// carriable member's file ([`CarriableIdentity`]). Built once per scan.
#[derive(Debug, Clone, Default)]
pub struct MachineStateScreen {
    inodes: HashMap<(u64, u64), MachineStateMember>,
    carriable: CarriableIdentity,
    /// Where the build could not list every matching file, if it could
    /// not. The gate then withholds everything ([`ScreenedExecutor::screen`]),
    /// and the scan refuses to run ([`ScreenedExecutor::gap`]).
    gap: Option<ScreenGap>,
}

/// The file each carriable member present on the host names, so another
/// name for that file screens as the member's alias whatever kind of
/// name it is. A symlink to the member's own path is caught by resolving
/// the path; these catch the two names resolution cannot:
///
/// - the file the member's own path resolves to, when that path is a
///   link (`/etc/hostname -> /etc/hn.real` makes `/etc/hn.real` the
///   member's content under another name), and every link to it;
/// - a hard link or a bind mount of the member's file, matched by
///   `(dev, ino)`.
///
/// Only a regular file counts: a member that is missing, or whose path
/// is a link to `/dev/null` or to a directory, names no file another path
/// could share. The inode is kept whatever the file's link count: a bind
/// mount of the file leaves it at one, and a hard link made after the
/// build raises it.
#[derive(Debug, Clone, Default)]
struct CarriableIdentity {
    /// The path each member's own path resolves to, where that differs
    /// from the member's own path.
    real: HashMap<PathBuf, CarriableMember>,
    /// The `(dev, ino)` of each member's file.
    inodes: HashMap<(u64, u64), CarriableMember>,
}

impl CarriableIdentity {
    /// Stats each carriable rule's path, through its links. Opens nothing.
    fn build(exec: &dyn Executor) -> Self {
        let mut identity = Self::default();
        for (rule, target) in RULES {
            let RuleTarget::Carriable(member) = *target else {
                continue;
            };
            let PathMatch::Exact(own) = *rule else {
                continue;
            };
            let own = Path::new(own);
            let Ok(meta) = exec.file_metadata(own) else {
                continue;
            };
            if !meta.is_regular() {
                continue;
            }
            if let Ok(resolved) = exec.resolve_final_target(own)
                && resolved != own
            {
                identity.real.entry(resolved).or_insert(member);
            }
            identity
                .inodes
                .entry((meta.dev, meta.ino))
                .or_insert(member);
        }
        identity
    }

    /// The member whose file a path names, by the path it resolves to or
    /// by its inode.
    fn member_of(
        &self,
        resolved: Option<&Path>,
        meta: Option<&FileMetadata>,
    ) -> Option<CarriableMember> {
        resolved
            .and_then(|r| self.real.get(r).copied())
            .or_else(|| meta.and_then(|m| self.inodes.get(&(m.dev, m.ino)).copied()))
    }
}

/// Why the screen could not list every file a withheld rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenGapCause {
    /// The tree goes deeper than the screen follows.
    TooDeep,
    /// The rules' trees hold more entries than one build examines.
    TooManyEntries,
    /// An entry's name is not UTF-8 and a rule could match it, or match
    /// below it, so the rule's spelling of it cannot be recorded.
    NameNotUtf8,
    /// The directory could not be listed in full.
    Unlistable(io::ErrorKind),
}

impl std::fmt::Display for ScreenGapCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooDeep => write!(f, "it is more than {SCREEN_MAX_DEPTH} directories deep"),
            Self::TooManyEntries => write!(f, "it holds more than {SCREEN_MAX_ENTRIES} entries"),
            Self::NameNotUtf8 => write!(f, "an entry's name is not UTF-8"),
            Self::Unlistable(kind) => write!(f, "it could not be listed in full ({kind})"),
        }
    }
}

/// A directory below which the screen could not establish which files
/// are machine-state files: the logical path a withheld rule names, the
/// rule's member, and why. Its text holds paths and fixed words only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenGap {
    pub dir: String,
    pub member: MachineStateMember,
    pub cause: ScreenGapCause,
}

impl std::fmt::Display for ScreenGap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cannot tell which files under {} are machine-state files ({}): {}. \
             Rename or remove the entry, or repair the directory or the link \
             to it, then re-run the scan",
            self.dir.escape_debug(),
            self.member.as_str(),
            self.cause
        )
    }
}

impl std::error::Error for ScreenGap {}

impl MachineStateScreen {
    /// Stats every host file a withheld rule matches, reading no file
    /// content. Each `Glob` and `Prefix` rule's tree is listed from the
    /// rule's own directory, by the raw bytes of each entry's name,
    /// following directory links (each directory once per mount and
    /// matching state, so a link cycle ends; every time where the mount
    /// is unknown) and keeping the logical spelling the rule matches, and
    /// descending only where a match is still possible. Where the listing cannot be completed the build records
    /// a [`ScreenGap`] and stops. `BasenameSuffix` rules are
    /// not enumerated: that would take a walk of `/etc`, and a keytab
    /// linked under another name is caught by its header.
    pub fn build(exec: &dyn HostRead) -> Self {
        let mut screen = Self {
            carriable: CarriableIdentity::build(exec),
            ..Self::default()
        };
        let mut budget = SCREEN_MAX_ENTRIES;
        for (rule, target) in RULES {
            let RuleTarget::Withheld(member) = *target else {
                continue;
            };
            let (root, nfa) = match *rule {
                PathMatch::Exact(path) => {
                    screen.note(exec, Path::new(path), member);
                    continue;
                }
                PathMatch::Glob(pattern) => (glob_dir(pattern), RuleNfa::glob(pattern)),
                PathMatch::Prefix(prefix) => {
                    (prefix.trim_end_matches('/'), RuleNfa::prefix(prefix))
                }
                PathMatch::BasenameSuffix(_) => continue,
            };
            let Ok(meta) = exec.file_metadata(Path::new(root)) else {
                continue;
            };
            let physical = exec
                .resolve_final_target(Path::new(root))
                .unwrap_or_else(|_| PathBuf::from(root));
            let state = nfa.read(&nfa.start(), format!("{root}/").chars().map(PathSym::Char));
            let mut walk = RuleWalk {
                rule: *rule,
                nfa,
                member,
                listed: HashMap::new(),
                budget: &mut budget,
            };
            if let Some(mount) = exec.mount_id(Path::new(root)) {
                walk.listed
                    .insert((meta.dev, meta.ino, mount), vec![state.clone()]);
            }
            let listed = walk.walk(
                &mut screen.inodes,
                exec,
                root,
                &physical,
                &state,
                SCREEN_MAX_DEPTH,
            );
            if let Err(gap) = listed {
                screen.gap = Some(gap);
                break;
            }
        }
        screen
    }

    fn note(&mut self, exec: &dyn Executor, path: &Path, member: MachineStateMember) {
        if let Ok(meta) = exec.file_metadata(path)
            && meta.is_regular()
        {
            self.inodes.entry((meta.dev, meta.ino)).or_insert(member);
        }
    }

    /// The withheld member whose file has this inode.
    pub fn member_by_inode(&self, meta: &FileMetadata) -> Option<MachineStateMember> {
        self.inodes.get(&(meta.dev, meta.ino)).copied()
    }
}

/// Which listing a directory shows: its `(dev, ino)` and the id of the
/// mount it is reached on ([`HostRead::mount_id`]). Inode identity alone
/// is not enough: two bind mounts of one directory share its inode, but a
/// mount below one view need not be below the other, so their entries can
/// differ. A mount shows one set of entries for one directory, so the
/// three together name a listing.
type ListingKey = (u64, u64, u64);

/// One withheld rule's tree, being listed.
struct RuleWalk<'b> {
    rule: PathMatch,
    nfa: RuleNfa,
    member: MachineStateMember,
    /// Each directory listed so far, by [`ListingKey`], with the matching
    /// states it was listed under. A directory reached again on the same
    /// mount under a state one of these covers holds nothing the rule has
    /// not already seen; under any other state it is listed again, since
    /// a link can give the same files a spelling the rule matches (a
    /// `.state` link back to `/etc/insights-client` makes
    /// `registration.json` there `.state/registration.json`). States and
    /// mounts are finite, so link cycles end. A directory whose mount is
    /// unknown is never in here: it is listed every time it is reached,
    /// and a cycle through it ends at [`SCREEN_MAX_DEPTH`] as a gap.
    listed: HashMap<ListingKey, Vec<MatchState>>,
    budget: &'b mut usize,
}

impl RuleWalk<'_> {
    /// Lists `physical`, the directory the logical path `logical` names,
    /// read under the rule's matching `state` after `logical/`, noting
    /// each matching regular file's inode and descending into each
    /// directory, linked or not, below which a match is still possible
    /// and which has not been listed under a covering state.
    fn walk(
        &mut self,
        inodes: &mut HashMap<(u64, u64), MachineStateMember>,
        exec: &dyn HostRead,
        logical: &str,
        physical: &Path,
        state: &MatchState,
        depth: usize,
    ) -> Result<(), ScreenGap> {
        let member = self.member;
        let gap = |dir: &str, cause| ScreenGap {
            dir: dir.to_string(),
            member,
            cause,
        };
        let names = match exec.read_dir_raw(physical) {
            Ok(names) => names,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(gap(logical, ScreenGapCause::Unlistable(e.kind()))),
        };
        for raw in names {
            *self.budget = self
                .budget
                .checked_sub(1)
                .ok_or_else(|| gap(logical, ScreenGapCause::TooManyEntries))?;
            // A name that is not UTF-8 has no spelling the rule's string
            // can match or the gate can name, so it is decided from its
            // bytes and what the entry is: a gap where the rule matches a
            // regular file's whole path, or could match a path below a
            // directory; else nothing. A UTF-8 name, a literal U+FFFD
            // included, is an ordinary name.
            let Some(name) = raw.to_str() else {
                if self.raw_entry_could_match(exec, physical, &raw, state) {
                    return Err(gap(logical, ScreenGapCause::NameNotUtf8));
                }
                continue;
            };
            let child = format!("{logical}/{name}");
            let child_physical = physical.join(name);
            // A dangling or looping link names no file to read through it.
            let Ok(meta) = exec.file_metadata(&child_physical) else {
                continue;
            };
            if meta.is_regular() {
                if self.rule.matches(&child) {
                    inodes.entry((meta.dev, meta.ino)).or_insert(self.member);
                }
                continue;
            }
            if !meta.is_directory() {
                continue;
            }
            let below = self
                .nfa
                .read(state, name.chars().chain(['/']).map(PathSym::Char));
            if !below.alive_below() {
                continue;
            }
            if let Some(mount) = exec.mount_id(&child_physical) {
                let seen = self.listed.entry((meta.dev, meta.ino, mount)).or_default();
                if seen.iter().any(|listed| listed.covers(&below)) {
                    continue;
                }
                seen.push(below.clone());
            }
            if depth == 0 {
                return Err(gap(&child, ScreenGapCause::TooDeep));
            }
            let next = exec
                .resolve_final_target(&child_physical)
                .unwrap_or(child_physical);
            self.walk(inodes, exec, &child, &next, &below, depth - 1)?;
        }
        Ok(())
    }
}

impl RuleWalk<'_> {
    /// Whether the rule could match the entry `raw`, a name that is not
    /// UTF-8 in `physical` read under `state`: a regular file only when
    /// its whole path matches, a directory when some path below it
    /// could. An entry that cannot be statted (a dangling link) names no
    /// file, as for a UTF-8 name; nor does anything else.
    fn raw_entry_could_match(
        &self,
        exec: &dyn HostRead,
        physical: &Path,
        raw: &OsStr,
        state: &MatchState,
    ) -> bool {
        let Ok(meta) = exec.file_metadata(&physical.join(raw)) else {
            return false;
        };
        let syms = raw_name_syms(raw);
        if meta.is_regular() {
            self.nfa.read(state, syms).accepts()
        } else if meta.is_directory() {
            self.nfa
                .read(state, syms.into_iter().chain([PathSym::Char('/')]))
                .alive_below()
        } else {
            false
        }
    }
}

/// One symbol of a path the rule automaton reads.
#[derive(Debug, Clone, Copy)]
enum PathSym {
    Char(char),
    /// A run of bytes in a raw name that is not UTF-8. No pattern
    /// character equals it, since every character is valid UTF-8; a `*`
    /// or `?` matches it.
    NotUtf8,
}

/// A raw directory entry name as automaton symbols: its valid UTF-8 runs
/// character by character, each invalid run as one [`PathSym::NotUtf8`].
fn raw_name_syms(name: &OsStr) -> Vec<PathSym> {
    let mut syms = Vec::new();
    for chunk in name.as_bytes().utf8_chunks() {
        syms.extend(chunk.valid().chars().map(PathSym::Char));
        if !chunk.invalid().is_empty() {
            syms.push(PathSym::NotUtf8);
        }
    }
    syms
}

/// A walked rule's pattern read as a nondeterministic automaton over a
/// path's characters, with `*` matching any run and `?` one character,
/// as [`glob_match_simple`] does. That is exact for [`match_glob`], whose
/// other two cases are subsets of the whole-path match. A `Prefix` rule
/// is its prefix then `*`.
struct RuleNfa {
    pat: Vec<char>,
}

/// The pattern positions live after reading the start of a path; the
/// last position is a whole match. Two paths reaching the same state
/// match exactly the same continuations, and a state that is live
/// wherever another is ([`covers`](Self::covers)) matches every
/// continuation that one does.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchState(Vec<bool>);

impl MatchState {
    /// Whether some longer path can still match: a live position short
    /// of the end.
    fn alive_below(&self) -> bool {
        self.0[..self.0.len() - 1].iter().any(|&live| live)
    }

    /// Whether the path read so far matches.
    fn accepts(&self) -> bool {
        self.0.last().copied().unwrap_or(false)
    }

    /// Whether every position live in `other` is live here.
    fn covers(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(&other.0)
            .all(|(&mine, &theirs)| mine || !theirs)
    }
}

impl RuleNfa {
    /// A `Glob` rule's pattern.
    fn glob(pattern: &str) -> Self {
        Self {
            pat: pattern.chars().collect(),
        }
    }

    /// A `Prefix` rule: everything that starts with `prefix`.
    fn prefix(prefix: &str) -> Self {
        Self {
            pat: prefix.chars().chain(['*']).collect(),
        }
    }

    /// The state before any character.
    fn start(&self) -> MatchState {
        let mut live = vec![false; self.pat.len() + 1];
        live[0] = true;
        self.close(&mut live);
        MatchState(live)
    }

    /// The state after reading `syms` from `state`.
    fn read(&self, state: &MatchState, syms: impl IntoIterator<Item = PathSym>) -> MatchState {
        let mut live = state.0.clone();
        for sym in syms {
            let mut next = vec![false; self.pat.len() + 1];
            for i in (0..self.pat.len()).filter(|&i| live[i]) {
                match (self.pat[i], sym) {
                    ('*', _) => next[i] = true,
                    ('?', _) => next[i + 1] = true,
                    (p, PathSym::Char(c)) if p == c => next[i + 1] = true,
                    _ => {}
                }
            }
            self.close(&mut next);
            live = next;
        }
        MatchState(live)
    }

    /// A `*` may match nothing: the position after a live `*` is live.
    fn close(&self, live: &mut [bool]) {
        for i in 0..self.pat.len() {
            if live[i] && self.pat[i] == '*' {
                live[i + 1] = true;
            }
        }
    }
}

/// The directory a glob's fixed stem names: everything before the
/// segment holding the first wildcard.
fn glob_dir(pattern: &str) -> &str {
    let first_wild = pattern.find(['*', '?']).unwrap_or(pattern.len());
    match pattern[..first_wild].rfind('/') {
        Some(0) | None => "/",
        Some(slash) => &pattern[..slash],
    }
}

/// The error the gate returns for a refused read. Its text names the
/// member, never the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachineStateRefusal {
    pub member: MachineStateMember,
}

impl std::fmt::Display for MachineStateRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "machine-state file ({}): contents not captured",
            self.member.as_str()
        )
    }
}

impl std::error::Error for MachineStateRefusal {}

fn refused(member: MachineStateMember) -> io::Error {
    io::Error::other(MachineStateRefusal { member })
}

/// The member a read was refused for, from an error the gate returned.
pub fn refusal(err: &io::Error) -> Option<MachineStateMember> {
    err.get_ref()?
        .downcast_ref::<MachineStateRefusal>()
        .map(|r| r.member)
}

/// The text an inspector records as a degraded reason when the gate
/// refused one of its reads. Fixed text and the path, never content.
pub fn left_out_reason(path: &str) -> String {
    format!("machine-state file left out: {path}")
}

/// The machine-state read gate: the only executor an inspector sees.
///
/// `read_file` screens a file before opening it, by its path, the path
/// it resolves to and its inode; then sniffs a two-byte keytab header;
/// then checks what it read for a whole-file private key. A withheld
/// answer, or another name for a carriable member, is an error that names
/// the member ([`refusal`]), so no collector that reads through the gate
/// can hold a withheld member's bytes, or a carriable member's under any
/// path but its own. `file_magic` screens the path the same way, then
/// the file it opened, and returns a [`FileMagic`], never bytes. Every
/// other method delegates: none returns a file's content. The gate does
/// not implement [`HostRead`], so it offers no prefix read.
pub struct ScreenedExecutor<'a> {
    inner: &'a dyn HostRead,
    screen: MachineStateScreen,
}

impl<'a> ScreenedExecutor<'a> {
    /// Wraps `inner`, building the screen from the host (no content read).
    pub fn new(inner: &'a dyn HostRead) -> Self {
        let screen = MachineStateScreen::build(inner);
        Self { inner, screen }
    }

    /// Where the screen could not list every file a withheld rule
    /// matches, if anywhere. The scan checks this before it reads
    /// anything and refuses to run, since a hard link or bind mount of a
    /// file it could not list would not be recognized. A gate with a gap
    /// withholds every path, so no other caller reads past it either.
    pub fn gap(&self) -> Option<&ScreenGap> {
        self.screen.gap.as_ref()
    }

    /// Logical path, resolved path, then inode. Opens nothing. Resolution
    /// and inode add withheld answers; they also find another name for a
    /// carriable member ([`Screened::CarriableAlias`]): a link to the
    /// member's own path, the file that path resolves to when it is a
    /// link, or a hard link or bind mount of the member's file
    /// ([`CarriableIdentity`]). rpm's copy of a member, by the path or the
    /// path it resolves to ([`rpm_backup_base`]), is that member: withheld
    /// as a withheld member, and another name for a carriable one.
    /// The member's own path stays [`Screened::Carriable`] whatever it
    /// resolves to. With a [`gap`](Self::gap), every path is withheld.
    pub fn screen(&self, path: &str) -> Screened {
        if let Some(gap) = &self.screen.gap {
            return Screened::Withheld(gap.member);
        }
        let by_path = classify_path(path);
        if let Some(RuleTarget::Withheld(member)) = by_path {
            return Screened::Withheld(member);
        }
        let resolved = self.inner.resolve_final_target(Path::new(path)).ok();
        let by_target = resolved
            .as_ref()
            .and_then(|resolved| classify_path(&resolved.to_string_lossy()));
        if let Some(RuleTarget::Withheld(member)) = by_target {
            return Screened::Withheld(member);
        }
        // rpm's copy of a member, by its path or the path it resolves to,
        // holds the member's content under a name no rule matches.
        let resolved_text = resolved.as_ref().map(|r| r.to_string_lossy());
        let by_backup = std::iter::once(path)
            .chain(resolved_text.as_deref())
            .find_map(|name| rpm_backup_base(name).and_then(classify_path));
        if let Some(RuleTarget::Withheld(member)) = by_backup {
            return Screened::Withheld(member);
        }
        let meta = self.inner.file_metadata(Path::new(path)).ok();
        if let Some(member) = meta.as_ref().and_then(|m| self.screen.member_by_inode(m)) {
            return Screened::Withheld(member);
        }
        match (by_path, by_target.or(by_backup)) {
            (Some(RuleTarget::Carriable(member)), _) => Screened::Carriable(member),
            (_, Some(RuleTarget::Carriable(member))) => Screened::CarriableAlias(member),
            _ => self
                .screen
                .carriable
                .member_of(resolved.as_deref(), meta.as_ref())
                .map_or(Screened::Ordinary, Screened::CarriableAlias),
        }
    }

    /// The decision for an unmanaged payload, a file the scan copies into
    /// its tarball byte for byte: [`screen`](Self::screen), with another
    /// name for a carriable member answered as that member withheld, since
    /// a copy under the payload's path would carry the member's content;
    /// then, for a regular file, the credential detectors over all of its
    /// bytes ([`payload_credential`], one streaming read to the end, in bounded
    /// memory). An SQLite companion file ([`sqlite_companion_main`]) is
    /// withheld as its database is: a write-ahead log holds rows written
    /// since the last checkpoint, private keys in an NSS `key4.db`
    /// included, but has its own header, so no detector reads it as the
    /// database. A companion whose database is missing is withheld when
    /// the database's name is an NSS key database's
    /// ([`NSS_SQLITE_KEY_DATABASE_NAMES`]), and otherwise judged by its own
    /// bytes alone. The unmanaged walk asks it before recording an item,
    /// and the bundler asks it again before copying. An error is a file the
    /// check could not read to its end; it is not a classification, and
    /// the caller decides what an unchecked file means.
    pub fn screen_payload(&self, path: &str) -> io::Result<Screened> {
        let screened = match self.screen(path) {
            Screened::CarriableAlias(member) => {
                Screened::Withheld(MachineStateMember::Carriable(member))
            }
            screened => screened,
        };
        if matches!(screened, Screened::Withheld(_)) {
            return Ok(screened);
        }
        if let Some(database) = sqlite_companion_main(path) {
            match self.screen_payload(database) {
                Ok(Screened::Withheld(member)) => return Ok(Screened::Withheld(member)),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let name = database.rsplit_once('/').map_or(database, |(_, name)| name);
                    if NSS_SQLITE_KEY_DATABASE_NAMES.contains(&name) {
                        return Ok(Screened::Withheld(MachineStateMember::PrivateKeyFile));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let file = Path::new(path);
        if !self.inner.file_metadata(file)?.is_regular() {
            return Ok(screened);
        }
        let mut reader = self.inner.open_read(file)?;
        Ok(match payload_credential(&mut reader)? {
            Some(member) => Screened::Withheld(member),
            None => screened,
        })
    }

    /// An unmanaged payload open for the bundler's copy, with its metadata, screened and
    /// opened by [`open_screened`](Self::open_screened): never waited on,
    /// refused with [`io::ErrorKind::InvalidInput`] when it is no longer a
    /// regular file, and no final link followed. The content is not
    /// screened here: the bundler screens the bytes as it copies them.
    pub fn open_payload(&self, path: &Path) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)> {
        let seen = FinalLink::seen(&self.inner.symlink_metadata(path)?);
        self.open_screened(path, seen)
    }

    /// `path` open for reading, after the screen: the path is refused as
    /// a withheld member or another name for a carriable member, then the
    /// file is opened once ([`HostRead::open_regular`]) and the open file
    /// screened by its inode before a byte is read. Another file can take
    /// the path between the path screen and the open, and only the handle
    /// says which one was opened: a withheld member's file is refused as
    /// that member, a carriable member's under another name as its alias,
    /// and a FIFO or device is an error, all unread. `links` goes to the
    /// open, which under [`FinalLink::Seen`] follows no final link and
    /// opens only the file the caller's `lstat` saw. The metadata is the
    /// open file's.
    fn open_screened(
        &self,
        path: &Path,
        links: FinalLink,
    ) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)> {
        let screened = self.screen(&path.to_string_lossy());
        match screened {
            Screened::Withheld(member) => return Err(refused(member)),
            Screened::CarriableAlias(member) => {
                return Err(refused(MachineStateMember::Carriable(member)));
            }
            Screened::Carriable(_) | Screened::Ordinary => {}
        }
        let (opened, file) = self.inner.open_regular(path, links)?;
        if let Some(member) = self.screen.member_by_inode(&opened) {
            return Err(refused(member));
        }
        if screened == Screened::Ordinary
            && let Some(member) = self.screen.carriable.member_of(None, Some(&opened))
        {
            return Err(refused(MachineStateMember::Carriable(member)));
        }
        Ok((opened, file))
    }

    /// The unscreened executor, for one of the reasons [`ScreenBypass`]
    /// names.
    pub fn bypass(&self, why: ScreenBypass) -> &dyn Executor {
        match why {
            ScreenBypass::SubscriptionSection => self.inner,
        }
    }
}

impl Executor for ScreenedExecutor<'_> {
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.inner.run(cmd, args)
    }

    fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> ExecResult {
        self.inner.run_with_timeout(cmd, args, timeout)
    }

    fn run_passthrough_stderr(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.inner.run_passthrough_stderr(cmd, args)
    }

    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        self.inner.run_with_line_callback(cmd, args, on_stderr_line)
    }

    /// Screen (refusing a withheld member and another name for a
    /// carriable member), sniff the keytab header, then, for a file whose
    /// first bytes can open a SEQUENCE in any spelling the classifier
    /// reads ([`opens_der_sequence`], which [`der_credential`] also starts
    /// with) or a keystore's prefix ([`may_open_keystore`]), its first
    /// [`DER_HEAD_MAX`] bytes for a DER private key, PKCS#12 archive or
    /// Java or PuTTY keystore, and for an NSS database
    /// ([`nss_key_records`]) the whole file, a read at a time, for its key
    /// records ([`payload_credential`]); then read, check the content. An
    /// NSS database is binary, so the text read alone would only fail on
    /// it, unchecked. A keytab is refused on its two header bytes. The
    /// sniffs run only on a regular file, so the gate never opens a FIFO a
    /// caller did not, and the whole-file read only on one within
    /// [`READ_FILE_SIZE_CAP`] by its metadata: the read refuses a larger
    /// one unread, whatever it holds. A failed or skipped sniff falls
    /// through to the read, which reports its own error, and whatever the
    /// read returns is checked whole.
    fn read_file(&self, path: &Path) -> io::Result<String> {
        let text = path.to_string_lossy();
        match self.screen(&text) {
            Screened::Withheld(member) => return Err(refused(member)),
            Screened::CarriableAlias(member) => {
                return Err(refused(MachineStateMember::Carriable(member)));
            }
            Screened::Carriable(_) | Screened::Ordinary => {}
        }
        let metadata = self.inner.file_metadata(path).ok();
        let regular = metadata.as_ref().is_none_or(FileMetadata::is_regular);
        let within_cap = metadata
            .as_ref()
            .is_some_and(|m| m.size <= READ_FILE_SIZE_CAP);
        if regular && let Ok(head) = self.inner.read_head(path, KEYTAB_HEADER_LEN) {
            if is_keytab_header(&head) {
                return Err(refused(MachineStateMember::KerberosKeytab));
            }
            if (opens_der_sequence(&head) || may_open_keystore(&head))
                && let Ok(head) = self.inner.read_head(path, DER_HEAD_MAX)
            {
                if let Some(member) = head_credential(&head) {
                    return Err(refused(member));
                }
                if within_cap
                    && nss_key_records(&head).is_some()
                    && let Ok((_, mut file)) = self.inner.open_regular(path, FinalLink::Follow)
                    && let Ok(Some(member)) = payload_credential(&mut file)
                {
                    return Err(refused(member));
                }
            }
        }
        let content = self.inner.read_file(path)?;
        if let Some(member) = credential_content(content.as_bytes()) {
            drop(content);
            return Err(refused(member));
        }
        Ok(content)
    }

    /// Screen the path as `read_file` does, open it once and screen the
    /// open file by its inode before reading a byte of it
    /// ([`ScreenedExecutor::open_screened`]). Returns what the first
    /// bytes are, never the bytes.
    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic> {
        FileMagic::read(&mut self.open_screened(path, links)?.1)
    }

    /// Screen the path and open the file once, screening the open file by
    /// its inode, as [`file_magic`](Executor::file_magic) does; read at
    /// most `max` bytes ([`read_capped`]); then refuse what
    /// [`read_file`](Executor::read_file) refuses by content: a keytab
    /// header, a DER private key or PKCS#12 archive in the first
    /// [`DER_HEAD_MAX`] bytes, or a keystore or whole-file credential
    /// ([`credential_content`]).
    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        let bytes = read_capped(self.open_screened(path, FinalLink::Follow)?.1, max)?;
        let head = &bytes[..bytes.len().min(DER_HEAD_MAX)];
        if let Some(member) = der_credential(head).or_else(|| credential_content(&bytes)) {
            drop(bytes);
            return Err(refused(member));
        }
        Ok(bytes)
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.inner.file_exists(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        self.inner.read_dir(path)
    }

    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>> {
        self.inner.read_dir_strict(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<String> {
        self.inner.read_link(path)
    }

    fn file_kind(&self, path: &Path) -> io::Result<FileKind> {
        self.inner.file_kind(path)
    }

    fn host_root(&self) -> &Path {
        self.inner.host_root()
    }

    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.resolve_final_target(path)
    }

    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.inner.file_metadata(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.inner.symlink_metadata(path)
    }
}

// ---------------------------------------------------------------------------
// Snapshot validation
// ---------------------------------------------------------------------------

use crate::snapshot::{InspectionSnapshot, SnapshotError};
use crate::types::Disposition;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// The top-level section validation leaves alone: `--preserve
/// subscription --ack-sensitive` stores certificates and keys there on
/// purpose.
const UNCHECKED_SECTION: &str = "subscription";

fn violation(path: &str, section: &str, why: &str) -> SnapshotError {
    SnapshotError::MachineState {
        path: path.to_string(),
        section: section.to_string(),
        why: why.to_string(),
    }
}

/// Checks a whole snapshot against the class, whatever any include flag
/// or variant selection says:
///
/// 1. no `config.files` entry sits at a withheld rule's path;
/// 2. a `config.files` entry at a carriable rule's path is a machine-state
///    row for that member (decided with a `machine_state` or
///    `machine_state_varies` reason, or locked as `machine_identity`; any
///    other disposition, another lock included, is refused), and a
///    machine-state row sits at its member's path;
/// 3. no string anywhere outside `subscription` is a keytab or a
///    whole-file private key ([`credential_content`]);
/// 4. a file row (any object holding a string `path` beside a string
///    `content` or `raw_content`, in any section) is never at a withheld
///    class path, and a carriable class path has exactly one, its own
///    machine-state entry, recognized by [`is_class_disposition`]; in a
///    fleet it has one per variant, and every file row there is one; no
///    path is in both `config.files` and `config.withheld`, and none is in
///    `config.withheld` twice;
/// 5. a path in `unmanaged_files.withheld` is in no `items` entry and is
///    listed once;
/// 6. in a fleet, the rows at a carriable path are all locked or none is,
///    share one disposition kind, reason or lock, and member, and at most
///    one is included, the selected variant (spec § 7.1 rules 11 to 13).
///
/// Because rules 3 and 4 walk the serialized value, a field or section
/// added later is checked with no list to update.
pub fn validate(snap: &InspectionSnapshot) -> Result<(), SnapshotError> {
    let norm = |p: &str| normal_path(p).unwrap_or_else(|| p.to_string());
    let fleet = snap.aggregate_meta.is_some();
    let mut withheld_paths: BTreeSet<String> = BTreeSet::new();
    let mut carriable_paths: BTreeSet<String> = BTreeSet::new();

    if let Some(config) = &snap.config {
        let mut ordinary: BTreeSet<String> = BTreeSet::new();
        for entry in &config.files {
            let path = norm(&entry.path);
            match (
                classify_path(&path),
                entry.disposition.machine_state_member(),
            ) {
                (Some(RuleTarget::Withheld(m)), _) => {
                    return Err(violation(
                        &entry.path,
                        "config.files",
                        &format!("a {} file is never held with content", m.as_str()),
                    ));
                }
                (Some(RuleTarget::Carriable(m)), Some(member)) if member == m => {}
                (Some(RuleTarget::Carriable(m)), _) => {
                    return Err(violation(
                        &entry.path,
                        "config.files",
                        &format!("a {} file must be a machine_state entry", m.as_str()),
                    ));
                }
                (None, Some(member)) => {
                    return Err(violation(
                        &entry.path,
                        "config.files",
                        &format!("a machine_state {} entry at another path", member.as_str()),
                    ));
                }
                (None, None) => {}
            }
            if entry.disposition.is_machine_state() {
                carriable_paths.insert(path.clone());
            }
            ordinary.insert(path);
        }
        if fleet {
            for path in &carriable_paths {
                let rows: Vec<&crate::types::config::ConfigFileEntry> = config
                    .files
                    .iter()
                    .filter(|e| norm(&e.path) == *path)
                    .collect();
                check_fleet_class_rows(&rows)?;
            }
        }
        for row in &config.withheld {
            let path = norm(&row.path);
            if ordinary.contains(&path) {
                return Err(violation(
                    &row.path,
                    "config",
                    "the path is both withheld and a config entry",
                ));
            }
            if !withheld_paths.insert(path) {
                return Err(violation(&row.path, "config.withheld", "listed twice"));
            }
        }
    }

    if let Some(unmanaged) = &snap.unmanaged_files {
        let items: BTreeSet<String> = unmanaged.items.iter().map(|i| norm(&i.path)).collect();
        let mut seen = BTreeSet::new();
        for row in &unmanaged.withheld {
            let path = norm(&row.path);
            if items.contains(&path) {
                return Err(violation(
                    &row.path,
                    "unmanaged_files",
                    "the path is both withheld and an item",
                ));
            }
            if !seen.insert(path.clone()) {
                return Err(violation(
                    &row.path,
                    "unmanaged_files.withheld",
                    "listed twice",
                ));
            }
            withheld_paths.insert(path);
        }
    }

    let value = serde_json::to_value(snap)?;
    let mut file_rows: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    if let serde_json::Value::Object(sections) = &value {
        for (section, body) in sections {
            if section == UNCHECKED_SECTION {
                continue;
            }
            walk_value(body, section, None, &mut file_rows)?;
        }
    }

    for (path, rows) in &file_rows {
        let (section, _) = &rows[0];
        if withheld_paths.contains(path)
            || matches!(classify_path(path), Some(RuleTarget::Withheld(_)))
        {
            return Err(violation(
                path,
                section,
                "a file row at a withheld machine-state path",
            ));
        }
        let own_entries = rows
            .iter()
            .all(|(section, class)| *class && section == "config");
        if carriable_paths.contains(path) && (!own_entries || (!fleet && rows.len() != 1)) {
            return Err(violation(
                path,
                section,
                "a machine-state path held by a row other than its own entry",
            ));
        }
    }
    Ok(())
}

/// The kind, reason or lock, and member of a machine-state row's
/// disposition, which every row at one fleet path shares (§ 7.1 rule 11).
fn class_form(d: &Disposition) -> Option<(&'static str, CarriableMember)> {
    use crate::defaults::reasons::{DefaultReason, LockReason};
    match d {
        Disposition::Decided {
            reason: Some(DefaultReason::MachineState { member }),
            ..
        } => Some(("machine_state", *member)),
        Disposition::Decided {
            reason: Some(DefaultReason::MachineStateVaries { member }),
            ..
        } => Some(("machine_state_varies", *member)),
        Disposition::Locked {
            reason: LockReason::MachineIdentity { member },
        } => Some(("machine_identity", *member)),
        _ => None,
    }
}

/// § 7.1 rules 13, 11 and 12 on the rows at one fleet carriable path, in
/// that order, so a lock on some variants is refused under its own name.
fn check_fleet_class_rows(
    rows: &[&crate::types::config::ConfigFileEntry],
) -> Result<(), SnapshotError> {
    use crate::types::aggregate::VariantSelection;
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let refuse = |why: &str| Err(violation(&first.path, "config.files", why));
    let locked = rows.iter().filter(|r| r.disposition.is_locked()).count();
    if locked != 0 && locked != rows.len() {
        return refuse(
            "the rows at a machine-state path are locked at some versions and not others",
        );
    }
    let form = class_form(&first.disposition);
    if rows.iter().any(|r| class_form(&r.disposition) != form) {
        return refuse(
            "the rows at a machine-state path must share one disposition, reason and member",
        );
    }
    let included: Vec<_> = rows
        .iter()
        .filter(|r| r.disposition.is_included())
        .collect();
    if included.len() > 1 {
        return refuse("more than one row included at a machine-state path");
    }
    if included
        .first()
        .is_some_and(|r| r.variant_selection == VariantSelection::Alternative)
    {
        return refuse("the included row at a machine-state path is not the selected version");
    }
    Ok(())
}

/// Whether a serialized disposition is a machine-state class row's: a
/// `decided` row with a `machine_state` or `machine_state_varies` reason,
/// or a row locked as `machine_identity`. It reads the value through the
/// `Disposition` deserializer, so it recognizes exactly what the
/// serializer writes and a renamed key cannot slip past it.
pub fn is_class_disposition(value: &serde_json::Value) -> bool {
    Disposition::deserialize(value).is_ok_and(|d| d.is_machine_state())
}

/// Rule 3 over every string under `value`, and the file rows rule 4
/// checks: `(section, is a machine_state entry)` by normalized path.
fn walk_value(
    value: &serde_json::Value,
    section: &str,
    near_path: Option<&str>,
    file_rows: &mut BTreeMap<String, Vec<(String, bool)>>,
) -> Result<(), SnapshotError> {
    match value {
        serde_json::Value::String(text) => {
            if let Some(member) = credential_content(text.as_bytes()) {
                return Err(violation(
                    near_path.unwrap_or("(no path)"),
                    section,
                    &format!("holds a credential ({})", member.as_str()),
                ));
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                walk_value(item, section, near_path, file_rows)?;
            }
        }
        serde_json::Value::Object(fields) => {
            let own_path = fields.get("path").and_then(|p| p.as_str());
            let holds_text = ["content", "raw_content"]
                .iter()
                .any(|k| fields.get(*k).is_some_and(|v| v.is_string()));
            if let (Some(path), true) = (own_path, holds_text) {
                let is_class = fields.get("disposition").is_some_and(is_class_disposition);
                let key = normal_path(path).unwrap_or_else(|| path.to_string());
                file_rows
                    .entry(key)
                    .or_default()
                    .push((section.to_string(), is_class));
            }
            for field in fields.values() {
                walk_value(field, section, own_path.or(near_path), file_rows)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::machine_state::MachineStateMember;

    #[test]
    fn classifies_by_table_order_and_normalizes_first() {
        let cases: &[(&str, Option<MachineStateMember>)] = &[
            ("/etc/machine-id", Some(M::MachineId)),
            ("etc/ssh/ssh_host_ed25519_key", Some(M::SshHostKey)),
            ("/etc/ssh/./ssh_host_ed25519_key", Some(M::SshHostKey)),
            ("/etc//ssh/ssh_host_ed25519_key", Some(M::SshHostKey)),
            ("/etc/ssh/ssh_host_rsa_key.pub", Some(M::SshHostKey)),
            (
                "/etc/ssh/ssh_host_rsa_key-cert.pub",
                Some(M::SshHostCertificate),
            ),
            ("/etc/myapp/service.keytab", Some(M::KerberosKeytab)),
            ("/etc/krb5.keytab.ad", Some(M::KerberosKeytab)),
            ("/etc/pki/tls/private/server.key", Some(M::PrivateKeyFile)),
            ("/etc/pki/tls/private", None),
            ("/etc/chrony.keys", Some(M::ServiceKey)),
            ("/etc/rndc.conf", Some(M::ServiceKey)),
            ("/etc/unbound/unbound_server.key", Some(M::ServiceKey)),
            (
                "/etc/iscsi/initiatorname.iscsi",
                Some(M::Carriable(CarriableMember::IscsiInitiatorName)),
            ),
            (
                "/etc/hostname",
                Some(M::Carriable(CarriableMember::Hostname)),
            ),
            ("/etc/insights-client/.registered", Some(M::InsightsState)),
            ("/etc/insights-client/tags.yaml", None),
            ("/etc/myapp/app.conf", None),
            ("/etc/../etc/machine-id", None),
            ("/etc/.keytab", None),
        ];
        for (path, want) in cases {
            assert_eq!(classify_path(path).map(RuleTarget::member), *want, "{path}");
        }
    }

    /// [`CarriableIdentity`] stats each carriable rule's one path, so a
    /// carriable rule that matched more than one path would leave its
    /// other files out of the identity set.
    #[test]
    fn every_carriable_rule_names_one_path() {
        for (rule, target) in RULES {
            if let RuleTarget::Carriable(member) = target {
                assert!(matches!(rule, Exact(_)), "{member:?}: {rule:?}");
            }
        }
    }

    #[test]
    fn every_member_is_the_target_of_a_rule() {
        let targets: Vec<MachineStateMember> = RULES.iter().map(|(_, t)| t.member()).collect();
        for member in MachineStateMember::WITHHELD {
            let by_content = MachineStateMember::BY_CONTENT_ONLY.contains(member);
            assert_eq!(
                targets.contains(member),
                !by_content,
                "{member:?}: a rule exactly when it is not found by content alone"
            );
        }
        for member in CarriableMember::ALL {
            assert!(
                targets.contains(&MachineStateMember::Carriable(*member)),
                "{member:?} has no rule"
            );
        }
        let cert = RULES
            .iter()
            .position(|(_, t)| t.member() == M::SshHostCertificate)
            .unwrap();
        let key = RULES
            .iter()
            .position(|(_, t)| t.member() == M::SshHostKey)
            .unwrap();
        assert!(cert < key, "the certificate rule precedes the key rule");
        for (_, target) in RULES {
            if let RuleTarget::Withheld(m) = target {
                assert!(
                    !matches!(m, M::Carriable(_)),
                    "withheld rules name withheld members"
                );
            }
        }
    }

    #[test]
    fn normal_path_refuses_traversal_and_controls() {
        assert_eq!(normal_path("etc/x").as_deref(), Some("/etc/x"));
        assert_eq!(normal_path("/etc/./x/").as_deref(), Some("/etc/x"));
        assert_eq!(normal_path("/etc/../x"), None);
        assert_eq!(normal_path("/etc/x\0"), None);
        assert_eq!(normal_path("/etc/x\ny"), None);
        assert_eq!(normal_path("/etc/x\u{2028}"), None);
        assert_eq!(normal_path("//"), None);
    }

    fn nfa(rule: PathMatch) -> RuleNfa {
        match rule {
            Glob(pattern) => RuleNfa::glob(pattern),
            Prefix(prefix) => RuleNfa::prefix(prefix),
            other => panic!("only Glob and Prefix rules are walked: {other:?}"),
        }
    }

    fn state(rule: PathMatch, start: &str) -> MatchState {
        let nfa = nfa(rule);
        nfa.read(&nfa.start(), start.chars().map(PathSym::Char))
    }

    /// The inventory descends only where a rule can still match, judged
    /// as `match_glob` judges a whole path.
    #[test]
    fn the_rule_automaton_prunes_only_dead_branches() {
        let cases: &[(PathMatch, &str, bool)] = &[
            (Glob("/etc/krb5.keytab.*"), "/etc/krb5.keytab.d/", true),
            (Glob("/etc/krb5.keytab.*"), "/etc/ssh/", false),
            (Glob("/etc/krb5.keytab.*"), "/etc/krb5.keytab", true),
            (
                Glob("/etc/cockpit/ws-certs.d/*.key"),
                "/etc/cockpit/ws-certs.d/sub/",
                true,
            ),
            (
                Glob("/etc/ssh/ssh_host_*"),
                "/etc/ssh/sshd_config.d/",
                false,
            ),
            (Glob("/etc/ssh/ssh_host_*"), "/etc/ssh/ssh_host_keys/", true),
            (
                Glob("/etc/insights-client/.*"),
                "/etc/insights-client/.state/",
                true,
            ),
            (
                Glob("/etc/insights-client/.*"),
                "/etc/insights-client/tags/",
                false,
            ),
            (
                Prefix("/etc/pki/tls/private/"),
                "/etc/pki/tls/private/x/",
                true,
            ),
            (Prefix("/etc/pki/tls/private/"), "/etc/pki/", true),
            (
                Prefix("/etc/pki/tls/private/"),
                "/etc/pki/tls/certs/",
                false,
            ),
        ];
        for (rule, start, want) in cases {
            assert_eq!(state(*rule, start).alive_below(), *want, "{rule:?} {start}");
        }
        // Agrees with match_glob on what it lets through.
        assert!(match_glob(
            "/etc/cockpit/ws-certs.d/*.key",
            "/etc/cockpit/ws-certs.d/sub/a.key"
        ));
    }

    /// A directory reached again under a state an earlier listing covers
    /// holds nothing new; one reached under a state no earlier listing
    /// covers, such as `.state/` linked back to its own directory, does.
    #[test]
    fn a_matching_state_covers_only_what_it_matches() {
        let insights = Glob("/etc/insights-client/.*");
        let root = state(insights, "/etc/insights-client/");
        let dot_state = state(insights, "/etc/insights-client/.state/");
        let twice = state(insights, "/etc/insights-client/.state/.state/");
        assert!(!root.covers(&dot_state));
        assert!(!dot_state.covers(&root));
        assert!(dot_state.covers(&twice));
        assert!(root.covers(&root));
    }

    /// A raw name is matched by its bytes: a run that is not UTF-8 equals
    /// no pattern character but a wildcard matches it.
    /// A raw name is read with each invalid run as a symbol only a
    /// wildcard takes. As a regular file it matters only when the rule
    /// matches its whole path; as a directory, when a path below it could
    /// match: a Latin-1 certificate under the `*.key` rule's directory is
    /// no match as a file, but a directory of that name could hold one.
    #[test]
    fn a_raw_name_could_match_only_where_a_wildcard_takes_it() {
        use std::os::unix::ffi::OsStrExt;
        let keytab = Glob("/etc/krb5.keytab.*");
        let private = Prefix("/etc/pki/tls/private/");
        let insights = Glob("/etc/insights-client/.*");
        let cockpit = Glob("/etc/cockpit/ws-certs.d/*.key");
        let certs = "/etc/cockpit/ws-certs.d/";
        // (rule, directory, name, matches as a file, could match below as a directory)
        let cases: &[(PathMatch, &str, &[u8], bool, bool)] = &[
            (keytab, "/etc/", b"\xe9quipe.conf", false, false),
            (keytab, "/etc/", b"krb5.keytab.\xff", true, true),
            (keytab, "/etc/", b"krb5\xff", false, false),
            (private, "/etc/pki/tls/private/", b"k\xff.pem", true, true),
            (
                insights,
                "/etc/insights-client/",
                b"\xffstate",
                false,
                false,
            ),
            (insights, "/etc/insights-client/", b".\xff", true, true),
            (cockpit, certs, b"caf\xe9.crt", false, true),
            (cockpit, certs, b"README\xff.txt", false, true),
            (cockpit, certs, b"caf\xe9.key", true, true),
        ];
        for (rule, dir, name, file, below) in cases {
            let nfa = nfa(*rule);
            let at = state(*rule, dir);
            let syms = raw_name_syms(OsStr::from_bytes(name));
            let read = nfa.read(&at, syms.iter().copied());
            assert_eq!(read.accepts(), *file, "{rule:?} {dir} {name:?} as a file");
            let under = nfa.read(&at, syms.into_iter().chain([PathSym::Char('/')]));
            assert_eq!(
                under.alive_below(),
                *below,
                "{rule:?} {dir} {name:?} as a directory"
            );
        }
    }

    #[test]
    fn glob_dir_is_the_fixed_stem() {
        assert_eq!(glob_dir("/etc/ssh/ssh_host_*"), "/etc/ssh");
        assert_eq!(glob_dir("/etc/insights-client/.*"), "/etc/insights-client");
        assert_eq!(
            glob_dir("/etc/cockpit/ws-certs.d/*.key"),
            "/etc/cockpit/ws-certs.d"
        );
    }

    #[test]
    fn refusal_round_trips_through_io_error() {
        let err = refused(M::PrivateKeyFile);
        assert_eq!(refusal(&err), Some(M::PrivateKeyFile));
        assert!(!err.to_string().is_empty());
        assert_eq!(refusal(&io::Error::other("x")), None);
        assert_eq!(refusal(&io::Error::from(io::ErrorKind::NotFound)), None);
    }

    #[test]
    fn credential_content_by_header_and_whole_file_key() {
        assert_eq!(
            credential_content(&[0x05, 0x02, 0xff, 0x00]),
            Some(M::KerberosKeytab)
        );
        assert_eq!(credential_content(b"\x05\x01abc"), Some(M::KerberosKeytab));
        let key =
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIB\n-----END ENCRYPTED PRIVATE KEY-----\n";
        assert_eq!(credential_content(key.as_bytes()), Some(M::PrivateKeyFile));
        let ec = "-----BEGIN EC PARAMETERS-----\nBgg=\n-----END EC PARAMETERS-----\n\
                  -----BEGIN EC PRIVATE KEY-----\nMHc=\n-----END EC PRIVATE KEY-----\n";
        assert_eq!(credential_content(ec.as_bytes()), Some(M::PrivateKeyFile));
        let p12 = "Bag Attributes\n    localKeyID: 01\nKey Attributes: <No Attributes>\n\
                   -----BEGIN PRIVATE KEY-----\nMII=\n-----END PRIVATE KEY-----\n\
                   subject=CN = x\nissuer=CN = x\n-----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----\n";
        assert_eq!(credential_content(p12.as_bytes()), Some(M::PrivateKeyFile));
        let cert = "-----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----\n";
        assert_eq!(credential_content(cert.as_bytes()), None);
        let embedded = format!("listen = 443\n{key}");
        assert_eq!(credential_content(embedded.as_bytes()), None);
        assert_eq!(credential_content(b"plain text"), None);
    }

    /// An OpenPGP armored key block with `label`, the armor headers gpg
    /// and Sequoia write, base64 lines and the checksum line.
    fn pgp_block(label: &str) -> String {
        format!(
            "-----BEGIN {label}-----\nVersion: GnuPG v2\n\
             Comment: \"Alice\" <alice@example.org>, https://example.org/key.asc\n\n{}=Xb7Q\n\
             -----END {label}-----\n",
            body()
        )
    }

    /// OpenPGP secret key armor is a private key to both checks, with its
    /// free-text armor headers and its checksum line, cut off or not, and
    /// embedded or whole; a public key block is not, alone or with a
    /// certificate beside it, and neither is a marker quoted in prose.
    #[test]
    fn openpgp_secret_key_armor_is_a_private_key() {
        let private = pgp_block("PGP PRIVATE KEY BLOCK");
        let secret = pgp_block("PGP SECRET KEY BLOCK");
        let public = pgp_block("PGP PUBLIC KEY BLOCK");
        let cut_off = private[..private.find("=Xb7Q").expect("the checksum")].to_owned();
        let cases: Vec<(&str, String, Option<M>, Option<M>)> = vec![
            // (name, bytes, whole-file answer, payload answer)
            (
                "private block",
                private.clone(),
                Some(M::PrivateKeyFile),
                Some(M::PrivateKeyFile),
            ),
            (
                "PGP 2 secret block",
                secret.clone(),
                Some(M::PrivateKeyFile),
                Some(M::PrivateKeyFile),
            ),
            (
                "public then private",
                format!("{public}{private}"),
                Some(M::PrivateKeyFile),
                Some(M::PrivateKeyFile),
            ),
            (
                "cut off",
                cut_off,
                Some(M::PrivateKeyFile),
                Some(M::PrivateKeyFile),
            ),
            (
                "embedded in a config file",
                format!("signing_key = <<EOF\n{private}EOF\n"),
                None,
                Some(M::PrivateKeyFile),
            ),
            (
                "escaped in JSON",
                format!("{{\"key\":\"{}\"}}", private.replace('\n', "\\n")),
                None,
                Some(M::PrivateKeyFile),
            ),
            ("public block", public.clone(), None, None),
            (
                "public block and a certificate",
                format!("{public}-----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----\n"),
                None,
                None,
            ),
            (
                "marker in prose",
                "Export it with gpg; the file starts -----BEGIN PGP PRIVATE KEY BLOCK----- \
                 and holds your secret key.\n"
                    .into(),
                None,
                None,
            ),
        ];
        for (name, text, whole, payload) in &cases {
            assert_eq!(
                credential_content(text.as_bytes()),
                *whole,
                "{name}, whole file"
            );
            assert_eq!(
                judge(text.as_bytes(), PAYLOAD_READ_CHUNK),
                *payload,
                "{name}"
            );
            assert_eq!(judge(text.as_bytes(), 7), *payload, "{name}, 7-byte reads");
        }
    }

    /// A reader that yields at most `n` bytes per call, as a pipe or a
    /// short read can.
    struct Chunked<'a> {
        bytes: &'a [u8],
        n: usize,
    }

    impl std::io::Read for Chunked<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let take = self.n.min(buf.len()).min(self.bytes.len());
            buf[..take].copy_from_slice(&self.bytes[..take]);
            self.bytes = &self.bytes[take..];
            Ok(take)
        }
    }

    fn judge(bytes: &[u8], n: usize) -> Option<MachineStateMember> {
        payload_credential(&mut Chunked { bytes, n }).expect("an in-memory read")
    }

    /// The fixtures under `testdata/keystores` are described in its
    /// README.
    ///
    /// Java JKS and JCEKS keystores, a JKS truststore included, are Java
    /// keystores and PuTTY key files are private keys, by their first
    /// bytes (made by keytool and puttygen); near-miss magics and text
    /// that mentions PuTTY are not.
    /// Each case is read whole, a few bytes at a time, with trailing
    /// bytes, and through the whole-content check; every positive passes
    /// the gate's two-byte sniff.
    #[test]
    fn keystores_are_found_by_their_first_bytes() {
        let key = Some(M::PrivateKeyFile);
        let java = Some(M::JavaKeystore);
        let ppk_v2 = include_str!("../testdata/keystores/id_rsa_v2.ppk");
        let mut jks_v1 = include_bytes!("../testdata/keystores/truststore.jks").to_vec();
        jks_v1[7] = 1;
        let mut jks_v3 = include_bytes!("../testdata/keystores/keystore.jks").to_vec();
        jks_v3[7] = 3;
        let mut mach_o = b"\xfe\xed\xfa\xcf\x00\x00\x00\x02".to_vec();
        mach_o.resize(256, 0);
        let cases: Vec<(&str, Vec<u8>, Option<M>)> = vec![
            (
                "JKS keystore",
                include_bytes!("../testdata/keystores/keystore.jks").to_vec(),
                java,
            ),
            (
                "JKS truststore",
                include_bytes!("../testdata/keystores/truststore.jks").to_vec(),
                java,
            ),
            ("JKS truststore, version 1", jks_v1, java),
            (
                "JCEKS keystore",
                include_bytes!("../testdata/keystores/keystore.jceks").to_vec(),
                java,
            ),
            (
                "JCEKS secret key",
                include_bytes!("../testdata/keystores/secret.jceks").to_vec(),
                java,
            ),
            (
                "PuTTY key, version 3",
                include_bytes!("../testdata/keystores/id_ed25519_v3.ppk").to_vec(),
                key,
            ),
            (
                "PuTTY key, version 3, encrypted",
                include_bytes!("../testdata/keystores/id_ecdsa_v3_enc.ppk").to_vec(),
                key,
            ),
            ("PuTTY key, version 2", ppk_v2.as_bytes().to_vec(), key),
            (
                "PuTTY key, version 2, CRLF",
                ppk_v2.replace('\n', "\r\n").into_bytes(),
                key,
            ),
            ("JKS magic, version 3", jks_v3, None),
            ("Mach-O magic", mach_o, None),
            (
                "PuTTY in prose",
                b"Convert the key with puttygen; the file opens \
                  PuTTY-User-Key-File-3: ssh-ed25519\n"
                    .to_vec(),
                None,
            ),
            (
                "PuTTY prefix with no version",
                b"PuTTY-User-Key-File-: ssh-rsa\n".to_vec(),
                None,
            ),
            (
                "PuTTY prefix, version not followed by a colon",
                b"PuTTY-User-Key-File-3 ssh-rsa\n".to_vec(),
                None,
            ),
        ];
        for (name, bytes, member) in &cases {
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *member, "{name}");
            assert_eq!(judge(bytes, 7), *member, "{name}, 7-byte reads");
            let trailing = [bytes.as_slice(), &[0x5a; 64]].concat();
            assert_eq!(judge(&trailing, 7), *member, "{name}, trailing bytes");
            assert_eq!(credential_content(bytes), *member, "{name}, whole content");
            if member.is_some() {
                assert!(
                    may_open_keystore(&bytes[..KEYTAB_HEADER_LEN]),
                    "{name}: the gate's sniff reads on"
                );
            }
        }
    }

    /// Every offset at which `needle` occurs in `haystack`.
    fn offsets(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
        haystack
            .windows(needle.len())
            .enumerate()
            .filter_map(|(i, w)| (w == needle).then_some(i))
            .collect()
    }

    /// `bytes` with every occurrence of each of `needles` overwritten
    /// with zeros.
    fn blanked(bytes: &[u8], needles: &[&[u8]]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        for needle in needles {
            for at in offsets(bytes, needle) {
                out[at..at + needle.len()].fill(0);
            }
        }
        out
    }

    /// An SQLite file with the given layout, its header's page size,
    /// reserved bytes and text encoding, then `body`.
    fn sqlite_file(page_size: u16, reserved: u8, encoding: u8, body: &[u8]) -> Vec<u8> {
        let mut file = vec![0; SQLITE_DB_HEADER_LEN];
        file[..SQLITE_HEADER.len()].copy_from_slice(SQLITE_HEADER);
        file[SQLITE_PAGE_SIZE_AT..SQLITE_PAGE_SIZE_AT + 2]
            .copy_from_slice(&page_size.to_be_bytes());
        file[SQLITE_RESERVED_AT] = reserved;
        file[SQLITE_ENCODING_AT + 3] = encoding;
        file.extend_from_slice(body);
        file
    }

    /// NSS key databases are private keys wherever in the file the
    /// records that name them sit; NSS certificate and module databases
    /// and an ordinary SQLite database are not.
    ///
    /// The legacy cases are certutil's own files (README). The 40-key
    /// `key3.db` is 24 KiB, and its `global-salt` and `password-check`
    /// records sit at 24491 and 24554, past the 16 KiB the first bytes
    /// checks read: it shipped from a real scan. Its PKCS#12 PBE OIDs and
    /// its password records are each blanked in turn, so each signal is
    /// shown to withhold it alone, the records from past the prefix. The
    /// SQLite cases are certutil's `key4.db`, with and without a password,
    /// and the NSS schema and rows rebuilt with 32 KiB pages, where the
    /// table record sits at 31296, and in UTF-16LE and UTF-16BE, the last
    /// with 512-byte pages, where the schema spans several pages. Two more
    /// rebuilds reserve 32 bytes of each 512-byte page, in UTF-16LE and
    /// UTF-16BE, and hold no marker: the schema record runs onto an
    /// overflow page after 35 bytes, and only their layout withholds
    /// them. Built headers show where that line falls: UTF-16 on
    /// 512-byte pages is withheld without a marker, UTF-8 there and
    /// UTF-16 on larger pages are not, and a header cut short is.
    ///
    /// Each case is read whole, 7 bytes at a time (every record is longer,
    /// so each is split across reads), with trailing bytes, and through
    /// the whole-content check; every positive passes the gate's sniff.
    #[test]
    fn nss_key_databases_are_found_wherever_their_records_sit() {
        let key = Some(M::PrivateKeyFile);
        let key3_40 = include_bytes!("../testdata/keystores/key3-40-keys.db");
        let pbe_oid: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x0c";
        let password_records: [&[u8]; 2] = [b"global-salt", b"password-check"];
        let records_only = blanked(key3_40, &[pbe_oid]);
        let oids_only = blanked(key3_40, &password_records);
        assert!(offsets(&records_only, pbe_oid).is_empty());
        assert!(
            password_records
                .iter()
                .flat_map(|r| offsets(&records_only, r))
                .all(|at| at > DER_HEAD_MAX),
            "the 40-key database's password records sit past the prefix"
        );
        let split_le = include_bytes!("../testdata/keystores/key4-utf16le-512-reserved.db");
        let split_be = include_bytes!("../testdata/keystores/key4-utf16be-512-reserved.db");
        for split in [split_le.as_slice(), split_be] {
            assert!(
                NSS_KEY_TABLE_RECORDS.iter().all(|r| !contains(split, r)),
                "the reserved-byte rebuilds split the schema record"
            );
        }
        let (utf8, utf16le, utf16be) = (1, 2, 3);
        let mut key3_le = include_bytes!("../testdata/keystores/key3.db").to_vec();
        key3_le[..4].copy_from_slice(&[0x61, 0x15, 0x06, 0x00]);
        let cases: Vec<(&str, Vec<u8>, Option<M>)> = vec![
            (
                "key3.db, one key",
                include_bytes!("../testdata/keystores/key3.db").to_vec(),
                key,
            ),
            ("key3.db, 40 keys", key3_40.to_vec(), key),
            ("key3.db, 40 keys, password records only", records_only, key),
            ("key3.db, 40 keys, PBE OIDs only", oids_only, key),
            ("key3.db, little-endian header", key3_le, key),
            (
                "key4.db, empty password",
                include_bytes!("../testdata/keystores/key4.db").to_vec(),
                key,
            ),
            (
                "key4.db, password",
                include_bytes!("../testdata/keystores/key4-password.db").to_vec(),
                key,
            ),
            (
                "key4.db, 32 KiB pages",
                include_bytes!("../testdata/keystores/key4-32k-pages.db").to_vec(),
                key,
            ),
            (
                "key4.db, UTF-16LE",
                include_bytes!("../testdata/keystores/key4-utf16le.db").to_vec(),
                key,
            ),
            (
                "key4.db, UTF-16BE, 512-byte pages",
                include_bytes!("../testdata/keystores/key4-utf16be-512.db").to_vec(),
                key,
            ),
            (
                "key4.db, UTF-16LE, 512-byte pages, 32 reserved",
                split_le.to_vec(),
                key,
            ),
            (
                "key4.db, UTF-16BE, 512-byte pages, 32 reserved",
                split_be.to_vec(),
                key,
            ),
            (
                "UTF-16LE, 512-byte pages, no marker",
                sqlite_file(512, 0, utf16le, &[0; 412]),
                key,
            ),
            (
                "UTF-16BE, 4 KiB pages, the marker",
                sqlite_file(4096, 0, utf16be, NSS_KEY_TABLE_RECORDS[2]),
                key,
            ),
            ("an SQLite header cut short", SQLITE_HEADER.repeat(2), key),
            (
                "UTF-16BE, 4 KiB pages, no marker",
                sqlite_file(4096, 0, utf16be, &[0; 3996]),
                None,
            ),
            (
                "UTF-16LE, 1 KiB pages, 255 reserved, no marker",
                sqlite_file(1024, 255, utf16le, &[0; 924]),
                None,
            ),
            (
                "UTF-8, 512-byte pages, 32 reserved, no marker",
                sqlite_file(512, 32, utf8, &[0; 412]),
                None,
            ),
            (
                "cert9.db",
                include_bytes!("../testdata/keystores/cert9.db").to_vec(),
                None,
            ),
            (
                "cert8.db",
                include_bytes!("../testdata/keystores/cert8.db").to_vec(),
                None,
            ),
            (
                "secmod.db",
                include_bytes!("../testdata/keystores/secmod.db").to_vec(),
                None,
            ),
            (
                "ordinary SQLite naming the table in a row",
                include_bytes!("../testdata/keystores/plain.db").to_vec(),
                None,
            ),
            (
                "the table statement without the SQLite header",
                b"-- CREATE TABLE nssPrivate (id)\n".to_vec(),
                None,
            ),
            (
                "the password records without the dbm header",
                b"global-salt password-check\n".to_vec(),
                None,
            ),
        ];
        let mut failures = Vec::new();
        for (name, bytes, member) in &cases {
            let trailing = [bytes.as_slice(), &[0x5a; 64]].concat();
            let verdicts = [
                ("whole reads", judge(bytes, PAYLOAD_READ_CHUNK)),
                ("7-byte reads", judge(bytes, 7)),
                ("trailing bytes", judge(&trailing, 7)),
                ("whole content", credential_content(bytes)),
            ];
            for (how, got) in verdicts {
                if got != *member {
                    failures.push(format!("{name}, {how}: {got:?}, want {member:?}"));
                }
            }
            if member.is_some() && !may_open_keystore(&bytes[..KEYTAB_HEADER_LEN]) {
                failures.push(format!("{name}: the gate's sniff does not read on"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The fixtures under `testdata/der-credentials` were generated once
    /// with OpenSSL; the directory records the commands.
    ///
    /// A DER private key at the start of a payload is a private key and a
    /// PKCS#12 archive is its own member, key-bearing or a truststore;
    /// certificates, CRLs, public keys and ordinary binaries are not
    /// credentials. Each case is read whole, a few bytes at a time, and
    /// with trailing bytes after it.
    #[test]
    fn der_keys_and_pkcs12_archives_are_found_by_structure() {
        let key = Some(M::PrivateKeyFile);
        let p12 = Some(M::Pkcs12Archive);
        let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
        elf.extend_from_slice(
            include_bytes!("../testdata/der-credentials/pkcs8-ec.der").as_slice(),
        );
        let mut gzip = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03".to_vec();
        gzip.extend_from_slice(
            include_bytes!("../testdata/der-credentials/keystore.p12").as_slice(),
        );
        let mut zip = b"PK\x03\x04\x14\x00\x00\x00\x08\x00".to_vec();
        zip.extend_from_slice(
            include_bytes!("../testdata/der-credentials/pkcs1-rsa.der").as_slice(),
        );
        // A deterministic run of bytes, starting with a SEQUENCE tag.
        let mut state: u32 = 0x2545_f491;
        let noise: Vec<u8> = std::iter::once(0x30)
            .chain((0..4096).map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            }))
            .collect();
        // PKCS#12 as Java and Windows write it: BER indefinite lengths.
        let mut indefinite = vec![0x30, 0x80, 0x02, 0x01, 0x03, 0x30, 0x80, 0x06, 0x09];
        indefinite.extend_from_slice(&OID_PKCS7_DATA);
        indefinite.extend_from_slice(&[0xa0, 0x80, 0x04, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]);
        // A PKCS#8 version byte that is not 0 or 1, and a PKCS#1 key one
        // INTEGER short.
        let mut bad_version = include_bytes!("../testdata/der-credentials/pkcs8-ec.der")
            .as_slice()
            .to_vec();
        bad_version[5] = 0x02;
        let mut short_rsa = vec![0x30, 0x18, 2, 1, 0];
        short_rsa.extend([2, 1, 1].repeat(7));
        let cases: Vec<(&str, Vec<u8>, Option<M>)> = vec![
            (
                "PKCS#8 EC",
                include_bytes!("../testdata/der-credentials/pkcs8-ec.der")
                    .as_slice()
                    .to_vec(),
                key,
            ),
            (
                "PKCS#8 encrypted",
                include_bytes!("../testdata/der-credentials/pkcs8-encrypted.der")
                    .as_slice()
                    .to_vec(),
                key,
            ),
            (
                "PKCS#1 RSA",
                include_bytes!("../testdata/der-credentials/pkcs1-rsa.der")
                    .as_slice()
                    .to_vec(),
                key,
            ),
            (
                "SEC1 EC",
                include_bytes!("../testdata/der-credentials/sec1-ec.der")
                    .as_slice()
                    .to_vec(),
                key,
            ),
            (
                "PKCS#12 with a key",
                include_bytes!("../testdata/der-credentials/keystore.p12")
                    .as_slice()
                    .to_vec(),
                p12,
            ),
            (
                "PKCS#12 truststore",
                include_bytes!("../testdata/der-credentials/truststore.p12")
                    .as_slice()
                    .to_vec(),
                p12,
            ),
            ("PKCS#12 indefinite lengths", indefinite, p12),
            (
                "X.509 certificate",
                include_bytes!("../testdata/der-credentials/cert.der")
                    .as_slice()
                    .to_vec(),
                None,
            ),
            (
                "CRL",
                include_bytes!("../testdata/der-credentials/crl.der")
                    .as_slice()
                    .to_vec(),
                None,
            ),
            (
                "public key",
                include_bytes!("../testdata/der-credentials/spki-ec.der")
                    .as_slice()
                    .to_vec(),
                None,
            ),
            ("ELF holding a key later", elf, None),
            ("gzip holding an archive later", gzip, None),
            ("zip holding a key later", zip, None),
            ("noise after a SEQUENCE tag", noise, None),
            ("PKCS#8 version 2", bad_version, None),
            ("eight INTEGERs", short_rsa, None),
            ("a lone SEQUENCE tag", vec![0x30], None),
            ("empty", Vec::new(), None),
        ];
        for (name, bytes, want) in &cases {
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *want, "{name}");
            assert_eq!(judge(bytes, 3), *want, "{name}, 3-byte reads");
            let mut trailing = bytes.clone();
            trailing.extend_from_slice(&[0x0a; 100]);
            if !bytes.is_empty() {
                assert_eq!(
                    judge(&trailing, PAYLOAD_READ_CHUNK),
                    *want,
                    "{name}, trailing bytes"
                );
            }
        }
    }

    /// A DER key cut off before its end is still a key once the elements
    /// that identify it are read, as a cut-off PEM key is; one cut inside
    /// those elements is not recognized.
    #[test]
    fn a_cut_off_der_key_is_judged_by_its_identifying_elements() {
        let sec1 = include_bytes!("../testdata/der-credentials/sec1-ec.der").as_slice();
        // SEQUENCE, version, the private key OCTET STRING header and the
        // [0] parameters header: the identifying elements.
        assert_eq!(judge(&sec1[..60], 5), Some(M::PrivateKeyFile));
        assert_eq!(judge(&sec1[..5], 5), None);
        let p12 = include_bytes!("../testdata/der-credentials/keystore.p12").as_slice();
        assert_eq!(judge(&p12[..40], 5), Some(M::Pkcs12Archive));
    }

    const PKCS8_EC: &[u8] = include_bytes!("../testdata/der-credentials/pkcs8-ec.der");
    const PKCS8_ENCRYPTED: &[u8] =
        include_bytes!("../testdata/der-credentials/pkcs8-encrypted.der");
    const PKCS1_RSA: &[u8] = include_bytes!("../testdata/der-credentials/pkcs1-rsa.der");
    const SEC1_EC: &[u8] = include_bytes!("../testdata/der-credentials/sec1-ec.der");
    const KEYSTORE: &[u8] = include_bytes!("../testdata/der-credentials/keystore.p12");
    const TRUSTSTORE: &[u8] = include_bytes!("../testdata/der-credentials/truststore.p12");
    const RSA_MULTIPRIME: &[u8] =
        include_bytes!("../testdata/der-credentials/pkcs1-rsa-multiprime.der");
    const DSA_TRADITIONAL: &[u8] =
        include_bytes!("../testdata/der-credentials/dsa-traditional.der");

    /// The content of the definite-length DER element `der` opens with.
    fn content(der: &[u8]) -> &[u8] {
        let (start, len) = match der[1] {
            n if n < 0x80 => (2, usize::from(n)),
            n => {
                let octets = usize::from(n & 0x7f);
                let len = der[2..2 + octets]
                    .iter()
                    .fold(0, |acc, b| acc * 256 + usize::from(*b));
                (2 + octets, len)
            }
        };
        &der[start..start + len]
    }

    /// The definite-length elements `content` holds, in order.
    fn children(mut content: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        while !content.is_empty() {
            let inner = self::content(content);
            let header = inner.as_ptr() as usize - content.as_ptr() as usize;
            let (child, rest) = content.split_at(header + inner.len());
            out.push(child);
            content = rest;
        }
        out
    }

    /// `tag` with `content`, in DER's shortest length.
    fn definite(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(u8::try_from(len).expect("short"));
        } else {
            let octets: Vec<u8> = len
                .to_be_bytes()
                .into_iter()
                .skip_while(|b| *b == 0)
                .collect();
            out.push(0x80 | u8::try_from(octets.len()).expect("few octets"));
            out.extend(octets);
        }
        out.extend_from_slice(content);
        out
    }

    /// `tag` with `content`, in BER's indefinite length.
    fn indefinite(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag, 0x80];
        out.extend_from_slice(content);
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// The BER spellings of the fixtures that OpenSSL 4.1.0 imports, as
    /// the fixtures README records: indefinite lengths at every level the
    /// check reads, constructed OCTET STRINGs, long-form lengths padded
    /// with zero octets, and universal tags written in the multi-byte
    /// form, padded or not, outside and inside. Each is a credential, as
    /// are traditional DSA and multi-prime RSA keys.
    #[test]
    fn ber_spellings_and_more_key_kinds_are_found() {
        let key = Some(M::PrivateKeyFile);
        let p12 = Some(M::Pkcs12Archive);
        let keys = [
            ("PKCS#8 EC", PKCS8_EC),
            ("PKCS#8 encrypted", PKCS8_ENCRYPTED),
            ("PKCS#1 RSA", PKCS1_RSA),
            ("SEC1 EC", SEC1_EC),
        ];
        let archives = [("keystore", KEYSTORE), ("truststore", TRUSTSTORE)];
        let mut cases: Vec<(String, Vec<u8>, Option<M>)> = Vec::new();
        for (name, der) in keys {
            cases.push((
                format!("{name}, indefinite"),
                indefinite(0x30, content(der)),
                key,
            ));
        }
        let every = keys
            .iter()
            .map(|k| (*k, key))
            .chain(archives.iter().map(|a| (*a, p12)));
        for ((name, der), want) in every {
            cases.push((
                format!("{name}, high tag"),
                [&[0x3f, 0x10], &der[1..]].concat(),
                want,
            ));
            cases.push((
                format!("{name}, padded high tag"),
                [&[0x3f, 0x80, 0x10], &der[1..]].concat(),
                want,
            ));
            let len = u32::try_from(content(der).len()).expect("small");
            cases.push((
                format!("{name}, padded length"),
                [&[0x30, 0x85, 0x00][..], &len.to_be_bytes(), content(der)].concat(),
                want,
            ));
        }
        let [version, alg, private] = children(content(PKCS8_EC))[..] else {
            panic!("PKCS#8 has three elements");
        };
        let octets = content(private);
        let split = [definite(0x04, &octets[..10]), definite(0x04, &octets[10..])].concat();
        cases.push((
            "PKCS#8, indefinite AlgorithmIdentifier".into(),
            definite(
                0x30,
                &[version, &indefinite(0x30, content(alg)), private].concat(),
            ),
            key,
        ));
        cases.push((
            "PKCS#8, constructed OCTET STRING".into(),
            definite(0x30, &[version, alg, &definite(0x24, &split)].concat()),
            key,
        ));
        cases.push((
            "PKCS#8, indefinite throughout".into(),
            indefinite(
                0x30,
                &[
                    version,
                    &indefinite(0x30, content(alg)),
                    &indefinite(0x24, &split),
                ]
                .concat(),
            ),
            key,
        ));
        cases.push((
            "PKCS#8, high-tag INTEGER".into(),
            definite(0x30, &[&[0x1f, 0x02], &content(PKCS8_EC)[1..]].concat()),
            key,
        ));
        let [enc_alg, enc_data] = children(content(PKCS8_ENCRYPTED))[..] else {
            panic!("encrypted PKCS#8 has two elements");
        };
        let data = content(enc_data);
        cases.push((
            "encrypted PKCS#8, indefinite throughout".into(),
            indefinite(
                0x30,
                &[
                    indefinite(0x30, content(enc_alg)),
                    indefinite(
                        0x24,
                        &[definite(0x04, &data[..16]), definite(0x04, &data[16..])].concat(),
                    ),
                ]
                .concat(),
            ),
            key,
        ));
        cases.push(("multi-prime RSA".into(), RSA_MULTIPRIME.to_vec(), key));
        cases.push((
            "multi-prime RSA, indefinite".into(),
            indefinite(0x30, content(RSA_MULTIPRIME)),
            key,
        ));
        cases.push(("traditional DSA".into(), DSA_TRADITIONAL.to_vec(), key));
        cases.push((
            "traditional DSA, indefinite".into(),
            indefinite(0x30, content(DSA_TRADITIONAL)),
            key,
        ));

        // Look-alikes that are not keys.
        let dsa = children(content(DSA_TRADITIONAL));
        let swapped = [dsa[0], dsa[2], dsa[1], dsa[3], dsa[4], dsa[5]].concat();
        cases.push((
            "DSA with p and q swapped".into(),
            definite(0x30, &swapped),
            None,
        ));
        cases.push((
            "six small INTEGERs".into(),
            definite(0x30, &[2, 1, 0].repeat(6)),
            None,
        ));
        let rsa = children(content(RSA_MULTIPRIME));
        cases.push((
            "version 1 RSA without otherPrimeInfos".into(),
            definite(0x30, &rsa[..9].concat()),
            None,
        ));
        cases.push((
            "a primitive with an indefinite length".into(),
            [&[0x30, 0x80, 0x02, 0x80], &content(PKCS8_EC)[2..]].concat(),
            None,
        ));
        cases.push((
            "a high tag over 30".into(),
            [&[0x3f, 0x1f], &PKCS8_EC[1..]].concat(),
            None,
        ));
        cases.push((
            "a length past any address".into(),
            [&[0x30, 0x89][..], &[0xff; 9], content(PKCS8_EC)].concat(),
            None,
        ));
        cases.push((
            "indefinite nesting with no end".into(),
            [
                &[0x30, 0x80, 0x02, 0x01, 0x00][..],
                &[0x30, 0x80].repeat(6000),
            ]
            .concat(),
            None,
        ));

        for (name, bytes, want) in &cases {
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *want, "{name}");
            assert_eq!(judge(bytes, 3), *want, "{name}, 3-byte reads");
            let mut trailing = bytes.clone();
            trailing.extend_from_slice(&[0x0a; 100]);
            assert_eq!(
                judge(&trailing, PAYLOAD_READ_CHUNK),
                *want,
                "{name}, trailing bytes"
            );
            if want.is_some() {
                let sniff = &bytes[..KEYTAB_HEADER_LEN];
                assert!(
                    opens_der_sequence(sniff),
                    "{name}: the gate sniff passes it"
                );
            }
        }
    }

    /// Empty OCTET STRING segments that move a constructed OCTET STRING's
    /// end past [`DER_HEAD_MAX`]: two bytes each.
    const PAD_SEGMENTS: usize = 8200;

    /// Past the elements that identify each structure comes opaque content
    /// OpenSSL reads whatever its length: an encrypted PKCS#8's IV and
    /// data, a SEC1 private key and what follows it, a PKCS#12 authSafe,
    /// a PKCS#8 key's explicit curve parameters. Padded with empty
    /// segments so it ends past the prefix, in an indefinite or a definite
    /// constructed OCTET STRING, each still imports with OpenSSL 4.1.0, as
    /// the fixtures README records (for the curve parameters, a P-256 key
    /// written with `ec_param_enc:explicit` and its base point padded),
    /// and is found by the headers before it. Where the end is inside the
    /// prefix, nothing may follow it.
    #[test]
    fn a_final_field_ending_past_the_prefix_is_read_by_its_header() {
        let pad = [0x04, 0x00].repeat(PAD_SEGMENTS);
        let padded = |octets: &[u8]| [definite(0x04, octets), pad.clone()].concat();
        let [enc_alg, enc_data] = children(content(PKCS8_ENCRYPTED))[..] else {
            panic!("encrypted PKCS#8 has two elements");
        };
        let data = padded(content(enc_data));
        let [pbe_oid, pbes2] = children(content(enc_alg))[..] else {
            panic!("an AlgorithmIdentifier with parameters");
        };
        let [kdf, scheme] = children(content(pbes2))[..] else {
            panic!("PBES2 has two elements");
        };
        let [cipher, iv] = children(content(scheme))[..] else {
            panic!("the cipher has an OID and an IV");
        };
        let scheme = definite(
            0x30,
            &[cipher, &indefinite(0x24, &padded(content(iv)))].concat(),
        );
        let padded_alg = definite(
            0x30,
            &[pbe_oid, &definite(0x30, &[kdf, &scheme].concat())].concat(),
        );
        let [p8_version, p8_alg, p8_private] = children(content(PKCS8_EC))[..] else {
            panic!("PKCS#8 has three elements");
        };
        let curve_params = definite(
            0x30,
            &[
                children(content(p8_alg))[0],
                &indefinite(0x24, &padded(&[4; 65])),
            ]
            .concat(),
        );
        let [version, private, params, public] = children(content(SEC1_EC))[..] else {
            panic!("SEC1 has four elements");
        };
        let private = padded(content(private));
        let [pfx_version, auth_safe, mac] = children(content(KEYSTORE))[..] else {
            panic!("a PFX has three elements");
        };
        let [data_oid, explicit] = children(content(auth_safe))[..] else {
            panic!("a ContentInfo has two elements");
        };
        let auth = padded(content(content(explicit)));
        let key = Some(M::PrivateKeyFile);
        let cases: Vec<(&str, Vec<u8>, Option<M>)> = vec![
            (
                "encrypted PKCS#8, indefinite data",
                definite(0x30, &[enc_alg, &indefinite(0x24, &data)].concat()),
                key,
            ),
            (
                "encrypted PKCS#8, indefinite IV",
                definite(0x30, &[&padded_alg, enc_data].concat()),
                key,
            ),
            (
                "PKCS#8, curve parameters",
                definite(0x30, &[p8_version, &curve_params, p8_private].concat()),
                key,
            ),
            (
                "encrypted PKCS#8, definite data in an indefinite SEQUENCE",
                indefinite(0x30, &[enc_alg, &definite(0x24, &data)].concat()),
                key,
            ),
            (
                "SEC1, indefinite private key",
                definite(
                    0x30,
                    &[version, &indefinite(0x24, &private), params, public].concat(),
                ),
                key,
            ),
            (
                "SEC1, definite private key in an indefinite SEQUENCE",
                indefinite(
                    0x30,
                    &[version, &definite(0x24, &private), params, public].concat(),
                ),
                key,
            ),
            (
                "PKCS#12, indefinite authSafe",
                definite(
                    0x30,
                    &[
                        pfx_version,
                        &definite(
                            0x30,
                            &[data_oid, &definite(0xa0, &indefinite(0x24, &auth))].concat(),
                        ),
                        mac,
                    ]
                    .concat(),
                ),
                Some(M::Pkcs12Archive),
            ),
        ];
        for (name, bytes, want) in &cases {
            assert!(bytes.len() > DER_HEAD_MAX, "{name}: longer than the prefix");
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *want, "{name}");
            assert_eq!(judge(bytes, 3), *want, "{name}, 3-byte reads");
        }
        // Inside the prefix, an element after the last field is seen.
        let followed = [enc_alg, enc_data, &[0x30, 0x00]].concat();
        assert_eq!(
            judge(&definite(0x30, &followed), 3),
            None,
            "encrypted, followed"
        );
        assert_eq!(
            judge(&indefinite(0x30, &followed), 3),
            None,
            "indefinite, followed"
        );
        let followed = [content(SEC1_EC), &[0x30, 0x00]].concat();
        assert_eq!(judge(&definite(0x30, &followed), 3), None, "SEC1, followed");
    }

    /// `der` with its first INTEGER, the version, spelled `version`.
    fn with_version(der: &[u8], version: &[u8]) -> Vec<u8> {
        let rest = &children(content(der))[1..];
        definite(0x30, &[definite(0x02, version), rest.concat()].concat())
    }

    /// OpenSSL 4.1.0 reads a traditional key's version into an int32 and
    /// checks it only to tell multi-prime RSA (version 1), and a PFX's as
    /// any INTEGER, so every version below imports, as the fixtures README
    /// records, and each is found by the rest of its structure; an empty
    /// key version (`02 00`) imports as 0. A two-prime RSA key at version 1
    /// and a key version of five octets do not import and are not found;
    /// PKCS#8 versions stay 0 and 1, as OpenSSL checks, empty not imported.
    #[test]
    fn nonstandard_versions_are_read_by_the_rest_of_the_structure() {
        let key = Some(M::PrivateKeyFile);
        let p12 = Some(M::Pkcs12Archive);
        let int32: [&[u8]; 9] = [
            &[0],
            &[1],
            &[2],
            &[4],
            &[0x7f],
            &[0x00, 0xff],
            &[0x01, 0x00],
            &[0x7f, 0xff, 0xff, 0xff],
            &[0xff],
        ];
        let five_octets: &[u8] = &[0x00, 0x80, 0x00, 0x00, 0x00];
        let mut cases: Vec<(String, Vec<u8>, Option<M>)> = Vec::new();
        for version in int32 {
            for (name, der) in [
                ("DSA", DSA_TRADITIONAL),
                ("SEC1", SEC1_EC),
                ("multi-prime RSA", RSA_MULTIPRIME),
            ] {
                cases.push((
                    format!("{name} {version:02x?}"),
                    with_version(der, version),
                    key,
                ));
            }
            let two_prime = if version == [1] { None } else { key };
            cases.push((
                format!("RSA {version:02x?}"),
                with_version(PKCS1_RSA, version),
                two_prime,
            ));
        }
        for version in int32.iter().copied().chain([five_octets]) {
            for (name, der) in [("keystore", KEYSTORE), ("truststore", TRUSTSTORE)] {
                cases.push((
                    format!("{name} {version:02x?}"),
                    with_version(der, version),
                    p12,
                ));
            }
        }
        for (name, der) in [
            ("DSA", DSA_TRADITIONAL),
            ("SEC1", SEC1_EC),
            ("RSA", PKCS1_RSA),
            ("multi-prime RSA", RSA_MULTIPRIME),
        ] {
            cases.push((
                format!("{name}, five-octet version"),
                with_version(der, five_octets),
                None,
            ));
            cases.push((
                format!("{name}, empty version"),
                with_version(der, &[]),
                key,
            ));
        }
        for (name, version) in [
            ("PKCS#8 version 2", &[2][..]),
            ("PKCS#8 empty version", &[]),
        ] {
            cases.push((name.into(), with_version(PKCS8_EC, version), None));
        }
        for (name, bytes, want) in &cases {
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *want, "{name}");
            assert_eq!(judge(bytes, 3), *want, "{name}, 3-byte reads");
        }
    }

    proptest::proptest! {
        /// The DER reader never panics, never names a payload that does
        /// not open with a SEQUENCE, and names none whose first two bytes
        /// the read gate's sniff would pass by.
        #[test]
        fn der_reader_is_total(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..512)) {
            let got = der_credential(&bytes);
            if !opens_der_sequence(&bytes) {
                proptest::prop_assert_eq!(got, None);
            }
            if got.is_some() {
                proptest::prop_assert!(opens_der_sequence(&bytes[..KEYTAB_HEADER_LEN]));
            }
        }
    }

    const MIB: usize = 1 << 20;

    /// A synthetic key body: base64 lines, not a real key.
    fn body() -> String {
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7\n".repeat(4)
    }

    /// Every payload is read to its end: a PEM private-key block anywhere
    /// in it is a key, whether the whole file, embedded in YAML or JSON,
    /// after more than a MiB of text, after binary bytes, or cut off at
    /// the end; a keytab header wins. Certificates, CRLs, large indented
    /// or space-led JSON, binaries, placeholders and quoted markers are
    /// not keys.
    #[test]
    fn payload_credential_reads_the_whole_payload() {
        let key =
            |label: &str| format!("-----BEGIN {label}-----\n{}-----END {label}-----\n", body());
        let yaml = format!(
            "server:\n  port: 443\ntls:\n  private_key: |\n{}  cert: x\n",
            key("PRIVATE KEY")
                .lines()
                .map(|l| format!("    {l}\n"))
                .collect::<String>()
        );
        let json = format!(
            "{{\"type\": \"service_account\", \"private_key\": \"{}\", \"client_email\": \"a@b\"}}",
            key("PRIVATE KEY").replace('\n', "\\n")
        );
        let late = format!(
            "{}{}",
            "setting = value\n".repeat(MIB / 15),
            key("EC PRIVATE KEY")
        );
        let rsa_encrypted = format!(
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\
             DEK-Info: AES-256-CBC,0123456789ABCDEF0123456789ABCDEF\n\n{}\
             -----END RSA PRIVATE KEY-----\n",
            body()
        );
        let mut in_binary = b"\x7fELF\x02\x01\xff\xfe\x00".to_vec();
        in_binary.extend_from_slice(key("OPENSSH PRIVATE KEY").as_bytes());
        in_binary.extend_from_slice(b"\x00\x80\x81");
        let mut keytab_with_key = vec![0x05, 0x02, 0x00];
        keytab_with_key.extend_from_slice(key("PRIVATE KEY").as_bytes());

        let cert = format!(
            "-----BEGIN CERTIFICATE-----\n{}-----END CERTIFICATE-----\n",
            body()
        );
        let big_crl = format!(
            "-----BEGIN X509 CRL-----\n{}-----END X509 CRL-----\n",
            "MIIBpzCBkAIBATANBgkqhkiG9w0BAQsFADA\n".repeat(MIB / 30)
        );
        let big_bundle = cert.repeat(MIB / cert.len() + 1);
        let indented_json = format!(
            "{{\n{}  \"end\": 0\n}}\n",
            "  \"item\": [1, 2, 3],\n".repeat(MIB / 20)
        );
        let spaced_json = format!(" {{\"items\":[{}]}}\n", ["0"; 600_000].join(","));
        let source_regex = "re = /^-----BEGIN OPENSSH PRIVATE KEY-----(?:\\r\\n|\\n)([\\s\\S]+)\
                            (?:\\r\\n|\\n)-----END OPENSSH PRIVATE KEY-----$/;\n";

        let cases: Vec<(&str, Vec<u8>, Option<MachineStateMember>)> = vec![
            (
                "whole-file key",
                key("ENCRYPTED PRIVATE KEY").into(),
                Some(M::PrivateKeyFile),
            ),
            (
                "RSA with headers",
                rsa_encrypted.into(),
                Some(M::PrivateKeyFile),
            ),
            ("YAML block scalar", yaml.into(), Some(M::PrivateKeyFile)),
            ("JSON string", json.into(), Some(M::PrivateKeyFile)),
            ("past the first MiB", late.into(), Some(M::PrivateKeyFile)),
            ("inside a binary", in_binary, Some(M::PrivateKeyFile)),
            (
                "cut off at the end",
                format!("note\n-----BEGIN PRIVATE KEY-----\n{}", body()).into(),
                Some(M::PrivateKeyFile),
            ),
            ("keytab", vec![0x05, 0x01, 0xff], Some(M::KerberosKeytab)),
            (
                "keytab holding PEM text",
                keytab_with_key,
                Some(M::KerberosKeytab),
            ),
            ("certificate", cert.into(), None),
            ("CRL over a MiB", big_crl.into(), None),
            ("certificate bundle over a MiB", big_bundle.into(), None),
            ("indented JSON over a MiB", indented_json.into(), None),
            ("space-led JSON over a MiB", spaced_json.into(), None),
            (
                "binary",
                b"\x7fELF\x02\x01\x01\x00\xff\xfe\x80 ordinary".to_vec(),
                None,
            ),
            (
                "placeholder",
                b"key: |\n  -----BEGIN PRIVATE KEY-----\n  -----END PRIVATE KEY-----\n".to_vec(),
                None,
            ),
            ("marker in a regex", source_regex.into(), None),
            (
                "marker in prose",
                format!(
                    "Paste the -----BEGIN PRIVATE KEY----- block here. {}",
                    body()
                )
                .into(),
                None,
            ),
            ("empty", Vec::new(), None),
        ];
        for (name, bytes, want) in &cases {
            assert_eq!(judge(bytes, PAYLOAD_READ_CHUNK), *want, "{name}");
            assert_eq!(judge(bytes, 7), *want, "{name}, 7-byte reads");
        }
    }

    /// A block split between two reads at any byte, the markers and
    /// labels included, is still one block; a negative control split the
    /// same way stays ordinary.
    #[test]
    fn a_block_split_across_reads_is_found() {
        let key = format!(
            "a: 1\nk: |\n  -----BEGIN OPENSSH PRIVATE KEY-----\n  {}  -----END OPENSSH PRIVATE KEY-----\n",
            body().replace('\n', "\n  ")
        );
        let cert = format!(
            "x = 1\n-----BEGIN CERTIFICATE-----\n{}-----END CERTIFICATE-----\n",
            body()
        );
        for split in 0..=key.len() {
            let (a, b) = key.as_bytes().split_at(split);
            let mut finder = PemKeyFinder::default();
            let found = finder.feed(a) || finder.feed(b) || finder.finish();
            assert!(found, "split at {split}");
        }
        for split in 0..=cert.len() {
            let (a, b) = cert.as_bytes().split_at(split);
            let mut finder = PemKeyFinder::default();
            assert!(
                !(finder.feed(a) || finder.feed(b) || finder.finish()),
                "split at {split}"
            );
        }
        assert_eq!(judge(key.as_bytes(), 1), Some(M::PrivateKeyFile));
    }

    /// Deterministic base64 text of `chars` characters, ending `=` padded
    /// like a real body. Not a real key.
    fn key_material(chars: usize) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut text: String = (0..chars)
            .map(|i| char::from(ALPHABET[(i * 7 + i / 3) % ALPHABET.len()]))
            .collect();
        text.replace_range(chars - 2.., "==");
        text
    }

    /// `material` wrapped `width` characters a line, each line led by
    /// `lead`, ended by `trail` and `eol`, between private-key markers
    /// labelled `label`.
    fn wrapped_key(
        label: &str,
        material: &str,
        width: usize,
        lead: &str,
        trail: &str,
        eol: &str,
    ) -> String {
        let mut text = format!("{lead}-----BEGIN {label}-----{eol}");
        for line in material.as_bytes().chunks(width) {
            text.push_str(lead);
            text.push_str(std::str::from_utf8(line).expect("ASCII"));
            text.push_str(trail);
            text.push_str(eol);
        }
        text.push_str(&format!("{lead}-----END {label}-----{eol}"));
        text
    }

    /// A throwaway test key with no other use: `openssl ecparam -name
    /// secp224r1 -genkey -noout | openssl ec -no_public`, a complete SEC1
    /// key of 44 bytes, 60 base64 characters.
    const P224_NO_PUBLIC: &str = "-----BEGIN EC PRIVATE KEY-----\n\
         MCoCAQEEHBxNjpedw/q3FhtEH8z8waY+IPuvElTSh8QdkM2gBwYFK4EEACE=\n\
         -----END EC PRIVATE KEY-----\n";

    /// A throwaway test key with no other use: `openssl ecparam -name
    /// secp112r1 -genkey -noout | openssl ec -no_public`, the smallest
    /// key `openssl ec` writes, 30 bytes, 40 base64 characters.
    const SECP112R1_NO_PUBLIC: &str = "-----BEGIN EC PRIVATE KEY-----\n\
         MBwCAQEEDjQhQBBXwaSzSB00/43AoAcGBSuBBAAG\n\
         -----END EC PRIVATE KEY-----\n";

    /// The same test key with its curve parameters dropped too, as
    /// OpenSSL's library writes SEC1 under `EC_PKEY_NO_PARAMETERS`: 21
    /// bytes, 28 base64 characters.
    const SECP112R1_NO_PARAMETERS: &str = "-----BEGIN EC PRIVATE KEY-----\n\
         MBMCAQEEDjQhQBBXwaSzSB00/43A\n\
         -----END EC PRIVATE KEY-----\n";

    /// A synthetic SEC1 key as OpenSSL before 1.1.0 writes it with neither
    /// curve parameters nor public key: the 11-byte scalar is not padded
    /// to the curve's size, so 18 bytes, 24 base64 characters. Not a key
    /// anyone holds.
    const LEGACY_SHORT_SCALAR: &str = "-----BEGIN EC PRIVATE KEY-----\n\
         MBACAQEECwEjRWeJq83vASNF\n\
         -----END EC PRIVATE KEY-----\n";

    /// The smallest SEC1 key a legacy writer produces: a nonzero one-byte
    /// scalar, 8 bytes, 12 base64 characters. Not a key anyone holds.
    const LEGACY_ONE_BYTE_SCALAR: &str = "-----BEGIN EC PRIVATE KEY-----\n\
         MAYCAQEEAQE=\n\
         -----END EC PRIVATE KEY-----\n";

    /// The PEM structure decides, whatever surrounds the block: a key is a
    /// private-key `BEGIN` marker and at least 64 characters of base64
    /// lines, in any whitespace OpenSSL reads, wrapping, escaped or
    /// quoted line form, however the block ends, or at least 12 when a
    /// private-key `END` marker closes them; a marker with no key lines
    /// after it is text, however it is quoted and whatever an earlier
    /// marker left open, and so is a short body nothing closes.
    #[test]
    fn the_verdict_follows_the_pem_structure() {
        let material = key_material(1_600);
        let one_line = format!("-----BEGIN PRIVATE KEY-----\n{}\n", key_material(64));
        let mut ff_vt = wrapped_key("PRIVATE KEY", &material, 64, "", "", "\n");
        ff_vt = ff_vt
            .replacen('\n', "\x0c\n", 2)
            .replacen("==\n", "==\x0b\n", 1);
        let key_json = wrapped_key("PRIVATE KEY", &material, 64, "", "", "\n").replace('\n', "\\n");
        let decoy = |padding: usize| {
            format!(
                "{{\"header\":\"-----BEGIN PRIVATE KEY-----\",\"padding\":\"{}\",\"key\":\"{key_json}\"}}",
                "A".repeat(padding)
            )
        };
        let python = format!(
            "KEY = (\n{}\n)\n",
            wrapped_key("PRIVATE KEY", &material, 64, "", "", "\n")
                .lines()
                .map(|l| format!("    \"{l}\\n\""))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let array = format!(
            "[{}]",
            wrapped_key("PRIVATE KEY", &material, 64, "", "", "\n")
                .lines()
                .map(|l| format!("\"{l}\""))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let dotnet = key_json.replace('+', "\\u002B").replace('/', "\\/");
        let commented = wrapped_key("RSA PRIVATE KEY", &material, 64, "# ", "", "\n");
        let space_joined = format!(
            "KEY=\"-----BEGIN PRIVATE KEY----- {} -----END PRIVATE KEY-----\"\n",
            material
                .as_bytes()
                .chunks(64)
                .map(|c| std::str::from_utf8(c).unwrap())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let short = key_material(12);
        let short_block = wrapped_key("EC PRIVATE KEY", &short, 64, "", "", "\n");
        let short_lines = |quote: &dyn Fn(&str) -> String, sep: &str| {
            short_block.lines().map(quote).collect::<Vec<_>>().join(sep)
        };

        let keys: Vec<(&str, String)> = vec![
            ("form feed and vertical tab before line ends", ff_vt),
            (
                "one character a line, 64 trailing spaces",
                wrapped_key("RSA PRIVATE KEY", &material, 1, "", &" ".repeat(64), "\n"),
            ),
            (
                "trailing control bytes OpenSSL strips",
                wrapped_key("EC PRIVATE KEY", &material, 64, "", "\x00\x01\x1f ", "\r\n"),
            ),
            ("the smallest key, one line", one_line),
            ("JSON string", format!("{{\"k\": \"{key_json}\"}}")),
            (
                "JSON with \\u and \\/ escapes",
                format!("{{\"k\": \"{dotnet}\"}}"),
            ),
            ("Python string per line", python),
            ("array of lines", array),
            ("commented out", commented),
            ("lines joined by spaces", space_joined),
            (
                "cut off by another marker",
                format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----BEGIN CERTIFICATE-----\nMII=\n",
                    key_material(128)
                ),
            ),
            ("P-224 without its public key", P224_NO_PUBLIC.to_string()),
            (
                "secp112r1 without its public key",
                SECP112R1_NO_PUBLIC.to_string(),
            ),
            (
                "secp112r1 without parameters or public key",
                SECP112R1_NO_PARAMETERS.to_string(),
            ),
            (
                "legacy SEC1 with an 11-byte scalar",
                LEGACY_SHORT_SCALAR.to_string(),
            ),
            (
                "legacy SEC1 with a one-byte scalar",
                LEGACY_ONE_BYTE_SCALAR.to_string(),
            ),
            ("closed 12 characters", short_block.clone()),
            (
                "closed 12 characters, CRLF and indented",
                wrapped_key("PRIVATE KEY", &short, 7, "  ", " ", "\r\n"),
            ),
            (
                "closed 12 characters, JSON string",
                format!("{{\"k\": \"{}\"}}", short_block.replace('\n', "\\n")),
            ),
            (
                "closed 12 characters, Python string per line",
                short_lines(&|l| format!("    \"{l}\\n\""), "\n"),
            ),
            (
                "closed 12 characters, array of lines",
                format!("[{}]", short_lines(&|l| format!("\"{l}\""), ", ")),
            ),
            (
                "closed 12 characters, commented out",
                wrapped_key("EC PRIVATE KEY", &short, 64, "# ", "", "\n"),
            ),
            (
                "closed 12 characters on the marker's line",
                format!(
                    "KEY=\"-----BEGIN EC PRIVATE KEY----- {short} -----END EC PRIVATE KEY-----\"\n"
                ),
            ),
            (
                "closed 44 characters with RFC 1421 headers",
                format!(
                    "-----BEGIN EC PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\
                     DEK-Info: AES-128-CBC,0123456789ABCDEF0123456789ABCDEF\n\n{}\n\
                     -----END EC PRIVATE KEY-----\n",
                    key_material(44)
                ),
            ),
        ];
        let mut padded: Vec<(String, String)> = Vec::new();
        for padding in (65_480..=65_560).step_by(4).chain([0, 1, 131_000]) {
            padded.push((format!("decoy padding {padding}"), decoy(padding)));
        }
        let mut wrong = Vec::new();
        for (name, text) in keys
            .iter()
            .map(|(n, t)| (n.to_string(), t.clone()))
            .chain(padded)
        {
            for read in [PAYLOAD_READ_CHUNK, 13] {
                if judge(text.as_bytes(), read) != Some(M::PrivateKeyFile) {
                    wrong.push(format!("{name}, {read}-byte reads: not a key"));
                }
            }
        }

        let mut binary =
            b"\x7fELF\x02\x01\x00\x00-----BEGIN PRIVATE KEY-----\x00-----END PRIVATE KEY-----\x00"
                .to_vec();
        binary.extend_from_slice(b"\xff\xfe-----BEGIN PRIVATE KEY-----\n\x00\x02\x7fELF\x00");
        let text: Vec<(&str, Vec<u8>)> = vec![
            (
                "delimiter-only JSON",
                br#"{"begin":"-----BEGIN PRIVATE KEY-----","end":"-----END PRIVATE KEY-----"}"#.to_vec(),
            ),
            (
                "minified JS variables",
                br#"var a="-----BEGIN PRIVATE KEY-----",b="-----END PRIVATE KEY-----";"#.to_vec(),
            ),
            (
                "minified JS object",
                br#"e.exports={begin:"-----BEGIN PRIVATE KEY-----",end:"-----END PRIVATE KEY-----"};"#.to_vec(),
            ),
            (
                "minified JS wrapping a variable",
                br#"return"-----BEGIN PRIVATE KEY-----\n"+t+"\n-----END PRIVATE KEY-----\n"}"#.to_vec(),
            ),
            (
                "JS array of markers",
                br#"["-----BEGIN PRIVATE KEY-----","-----END PRIVATE KEY-----"]"#.to_vec(),
            ),
            ("binary resource", binary),
            (
                "comment at the end of a script",
                b"#!/bin/sh\nopenssl pkey -in \"$1\"\n# \"-----BEGIN PRIVATE KEY-----\" is a delimiter".to_vec(),
            ),
            (
                "unquoted comment at the end",
                b"# -----BEGIN PRIVATE KEY----- is a delimiter\n".to_vec(),
            ),
            (
                "prose between markers",
                b"# -----BEGIN PRIVATE KEY-----\n# The key goes between these markers\n\
                  # and must be base64 encoded, one line after another\n# -----END PRIVATE KEY-----\n"
                    .to_vec(),
            ),
            (
                "shell template",
                b"cat <<EOF\n-----BEGIN PRIVATE KEY-----\n${KEY}\n-----END PRIVATE KEY-----\nEOF\n".to_vec(),
            ),
            (
                "decoy padding then text",
                format!(
                    "{{\"header\":\"-----BEGIN PRIVATE KEY-----\",\"padding\":\"{}\"}}\n{}",
                    "A".repeat(65_500),
                    "B".repeat(100)
                )
                .into_bytes(),
            ),
            (
                "closed 11 characters",
                wrapped_key("EC PRIVATE KEY", &key_material(11), 64, "", "", "\n").into_bytes(),
            ),
            (
                "60 characters cut off",
                format!("-----BEGIN EC PRIVATE KEY-----\n{}\n", key_material(60)).into_bytes(),
            ),
            (
                "60 characters cut off inside the END marker",
                format!(
                    "-----BEGIN EC PRIVATE KEY-----\n{}\n-----END EC PRIV",
                    key_material(60)
                )
                .into_bytes(),
            ),
            (
                "60 characters then prose",
                format!(
                    "-----BEGIN EC PRIVATE KEY-----\n{}\nEnd of the example.\n",
                    key_material(60)
                )
                .into_bytes(),
            ),
            (
                "60 characters closed by a certificate's END",
                format!(
                    "-----BEGIN EC PRIVATE KEY-----\n{}\n-----END CERTIFICATE-----\n",
                    key_material(60)
                )
                .into_bytes(),
            ),
        ];
        for (name, bytes) in &text {
            for read in [PAYLOAD_READ_CHUNK, 13] {
                if judge(bytes, read).is_some() {
                    wrong.push(format!("{name}, {read}-byte reads: a key"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    mod pem_properties {
        use super::super::*;
        use proptest::prelude::*;

        const LABELS: &[&str] = &[
            "PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "RSA PRIVATE KEY",
            "EC PRIVATE KEY",
            "DSA PRIVATE KEY",
            "OPENSSH PRIVATE KEY",
        ];

        fn base64(bytes: &[u8]) -> String {
            const ALPHABET: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let n = chunk
                    .iter()
                    .enumerate()
                    .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
                for i in 0..4 {
                    if i <= chunk.len() {
                        out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
                    } else {
                        out.push('=');
                    }
                }
            }
            out
        }

        /// How a generated key's lines are written.
        #[derive(Debug, Clone, Copy)]
        enum Form {
            /// Real line ends, LF or CRLF.
            Plain,
            /// A JSON string: `\n` escapes.
            Json,
            /// One quoted string per line, as Python or C concatenates them.
            Quoted,
        }

        fn whitespace() -> impl Strategy<Value = String> {
            proptest::collection::vec(
                prop::sample::select(vec![" ", "\t", "\x0b", "\x0c", "\x00"]),
                0..8,
            )
            .prop_map(|w| w.concat())
        }

        fn text_without_markers() -> impl Strategy<Value = String> {
            "[a-zA-Z0-9 .,;:!?(){}<>\\n]{0,200}"
        }

        /// A block's lines: the `BEGIN` marker, `material` wrapped
        /// `width` characters a line, then `tail` unless it is empty.
        fn block_lines(label: &str, material: &str, width: usize, tail: &str) -> Vec<String> {
            let mut lines = vec![format!("-----BEGIN {label}-----")];
            for chunk in material.as_bytes().chunks(width) {
                lines.push(std::str::from_utf8(chunk).expect("base64").to_string());
            }
            if !tail.is_empty() {
                lines.push(tail.to_string());
            }
            lines
        }

        /// `lines` written in `form`, each led by `lead` and followed by
        /// `trail` where the form has room for them.
        fn write_block(
            lines: &[String],
            form: Form,
            lead: &str,
            trail: &str,
            crlf: bool,
        ) -> String {
            let eol = if crlf { "\r\n" } else { "\n" };
            match form {
                Form::Plain => lines
                    .iter()
                    .map(|l| format!("{lead}{l}{trail}{eol}"))
                    .collect(),
                Form::Json => format!(
                    "{{\"key\": \"{}\"}}",
                    lines
                        .iter()
                        .map(|l| format!("{l}{}\\n", " ".repeat(trail.len())))
                        .collect::<String>()
                ),
                Form::Quoted => lines
                    .iter()
                    .map(|l| format!("{lead}\"{l}\\n\"{eol}"))
                    .collect(),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(256))]

            /// A key of any size, wrapped at any width, with any leading
            /// and trailing whitespace OpenSSL accepts, in any line form,
            /// with or without its `END` line, anywhere in a file, read in
            /// any buffer size, is a key. A key under 64 characters,
            /// down to the 8 bytes of the smallest, is one with its
            /// `END` line.
            #[test]
            fn a_wrapped_key_is_a_key(
                key in proptest::collection::vec(any::<u8>(), 8..1_200),
                label in prop::sample::select(LABELS),
                width in 1usize..=80,
                lead in "[ \t]{0,6}",
                trail in whitespace(),
                crlf in any::<bool>(),
                form in prop::sample::select(vec![Form::Plain, Form::Json, Form::Quoted]),
                end in any::<bool>(),
                prefix in text_without_markers(),
                suffix in text_without_markers(),
                read in 1usize..=4_096,
            ) {
                let material = base64(&key);
                let end = end || material.len() < KEY_MATERIAL_MIN;
                let tail = if end { format!("-----END {label}-----") } else { String::new() };
                let lines = block_lines(label, &material, width, &tail);
                let block = write_block(&lines, form, &lead, &trail, crlf);
                let text = format!("{prefix}\n{block}{suffix}");
                let mut finder = PemKeyFinder::default();
                let found = text.as_bytes().chunks(read).any(|c| finder.feed(c)) || finder.finish();
                prop_assert!(found, "{text:?}");
            }

            /// Fewer than 64 characters of base64 lines after a
            /// private-key marker, in any line form, are not a key unless
            /// a private-key `END` marker closes them: not when the file
            /// ends, inside the `END` marker or after them, nor at other
            /// text or a certificate's markers.
            #[test]
            fn a_short_body_nothing_closes_is_not_a_key(
                key in proptest::collection::vec(any::<u8>(), 1..=45),
                label in prop::sample::select(LABELS),
                width in 1usize..=80,
                lead in "[ \t]{0,6}",
                trail in whitespace(),
                crlf in any::<bool>(),
                form in prop::sample::select(vec![Form::Plain, Form::Json, Form::Quoted]),
                tail in prop::sample::select(vec![
                    "",
                    "-----END ",
                    "-----END CERTIFICATE-----",
                    "-----BEGIN CERTIFICATE-----",
                    "}",
                    "...",
                ]),
                prefix in text_without_markers(),
                read in 1usize..=4_096,
            ) {
                let material = base64(&key);
                let tail = if tail == "-----END " { format!("-----END {label}") } else { tail.to_string() };
                let lines = block_lines(label, &material, width, &tail);
                let text = format!("{prefix}\n{}", write_block(&lines, form, &lead, &trail, crlf));
                let mut finder = PemKeyFinder::default();
                let found = text.as_bytes().chunks(read).any(|c| finder.feed(c)) || finder.finish();
                prop_assert!(!found, "{text:?}");
            }

            /// Text holding private-key markers but no base64 line between
            /// them, on one line or many, is not a key.
            #[test]
            fn markers_around_text_are_not_a_key(
                label in prop::sample::select(LABELS),
                words in proptest::collection::vec(
                    ("[a-zA-Z0-9]{1,12}", prop::sample::select(vec![" ", ". ", ", ", "! ", "(", ")", "<", ">", "@", "&", "*", "%", "$", ":", ";", "_", "~", "|", "[", "]", "{", "}"])),
                    0..40,
                ),
                lines in proptest::collection::vec(
                    ("[ \t]{0,4}", prop::sample::select(vec!["", "# "]), "[a-zA-Z0-9]{1,12}", prop::sample::select(vec![" ", ".", "!", "(", "<", "@", "&", "*", "%", "_", "~", "|", ":", ","]), "[a-zA-Z0-9 ]{1,40}"),
                    0..20,
                ),
                many in any::<bool>(),
                end in any::<bool>(),
                prefix in text_without_markers(),
                suffix in text_without_markers(),
                read in 1usize..=4_096,
            ) {
                let filler = if many {
                    lines
                        .iter()
                        .map(|(lead, hash, first, sep, rest)| format!("\n{lead}{hash}{first}{sep}{rest}"))
                        .collect::<String>()
                } else {
                    words.iter().map(|(w, sep)| format!("{w}{sep}")).collect::<String>()
                };
                let end = if end { format!("-----END {label}-----") } else { String::new() };
                let text = format!("{prefix}-----BEGIN {label}-----{filler}\n{end}{suffix}");
                let mut finder = PemKeyFinder::default();
                let found = text.as_bytes().chunks(read).any(|c| finder.feed(c)) || finder.finish();
                prop_assert!(!found, "{text:?}");
            }
        }
    }
}
