//! Password hash formats as crypt(5) documents them, shared by the shadow
//! pass, which classes an account's password field, and redaction, which
//! finds hashes in files. One list, so the two cannot disagree on what a
//! hash is.

use regex::Regex;
use std::sync::LazyLock;

/// A password hash encoding, as crypt(5) documents it: the formats the
/// redaction patterns and the shadow pass recognise. Where each is found
/// in free text is its [`Detection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashFormat {
    /// `$1$`, md5crypt.
    Md5Crypt,
    /// `$2$`, `$2a$`, `$2b$`, `$2x$`, `$2y$`, bcrypt.
    Bcrypt,
    /// `$3$$` and 32 hex digits, the NT hash.
    NtHash,
    /// `$5$`, sha256crypt.
    Sha256Crypt,
    /// `$6$`, sha512crypt.
    Sha512Crypt,
    /// `$y$`, yescrypt.
    Yescrypt,
    /// `$gy$`, gost-yescrypt.
    GostYescrypt,
    /// `$7$`, scrypt.
    Scrypt,
    /// `$sha1$`, sha1crypt.
    Sha1Crypt,
    /// Traditional DES: 13 characters, two of salt and one 11-character
    /// block.
    Des,
    /// bigcrypt: DES's salt and 2 to 16 blocks, 24 to 178 characters.
    BigCrypt,
    /// BSDI extended DES: `_`, 4 count, 4 salt and one block.
    BsdiDes,
}

/// The tail every `$id$` format but the NT hash takes: one or two `$`
/// separated parameter and salt fields, then the hash. Looser than
/// crypt(5)'s exact lengths on purpose, so a variant crypt(5) does not
/// list (another `rounds=`, a longer salt) is still a hash.
macro_rules! modular_tail {
    () => {
        r"\$(?:[A-Za-z0-9./+=]+\$){1,2}[A-Za-z0-9./+=]+"
    };
}

/// Two characters of crypt's base64 alphabet, DES's salt.
macro_rules! des_salt {
    () => {
        "[./0-9A-Za-z]{2}"
    };
}

/// One DES output block: 11 characters of crypt's base64 alphabet, the
/// last carrying 4 of its 6 bits, so it is one of the 16 characters whose
/// index in `./0-9A-Za-z` is a multiple of 4. That last character is what
/// keeps most 13-letter words from reading as a hash (`administrator`).
macro_rules! des_block {
    () => {
        "[./0-9A-Za-z]{10}[.26AEIMQUYcgkosw]"
    };
}

/// Where redaction can tell a [`HashFormat`] from ordinary text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    /// A `$id$` prefix, which no ordinary word starts with: matched
    /// anywhere.
    Anywhere,
    /// No prefix, or BSDI's `_`, which identifiers start with too: a run
    /// an ordinary word or identifier can spell (`_loadUserPreferences`),
    /// matched only where a credential is: a password field
    /// (`ACCOUNT_FIELD_HASH`, `LAST_FIELD_HASH`), a key named for a
    /// password hash (`HASH_KEY_VALUE`) and kickstart's crypted password
    /// (`KICKSTART_ROOTPW_HASH`, `KICKSTART_USER_HASH`). A credential
    /// key's value is masked whole by the credential patterns.
    CredentialContext,
}

impl HashFormat {
    /// Every format, `$id$` ones first.
    pub const ALL: [HashFormat; 12] = [
        HashFormat::Md5Crypt,
        HashFormat::Bcrypt,
        HashFormat::NtHash,
        HashFormat::Sha256Crypt,
        HashFormat::Sha512Crypt,
        HashFormat::Yescrypt,
        HashFormat::GostYescrypt,
        HashFormat::Scrypt,
        HashFormat::Sha1Crypt,
        HashFormat::Des,
        HashFormat::BigCrypt,
        HashFormat::BsdiDes,
    ];

    /// The format's regex, unanchored and without capture groups.
    pub fn pattern(self) -> &'static str {
        match self {
            HashFormat::Md5Crypt => concat!(r"\$1", modular_tail!()),
            HashFormat::Bcrypt => concat!(r"\$2[abxy]?", modular_tail!()),
            HashFormat::NtHash => r"\$3\$\$[0-9a-fA-F]{32}",
            HashFormat::Sha256Crypt => concat!(r"\$5", modular_tail!()),
            HashFormat::Sha512Crypt => concat!(r"\$6", modular_tail!()),
            HashFormat::Yescrypt => concat!(r"\$y", modular_tail!()),
            HashFormat::GostYescrypt => concat!(r"\$gy", modular_tail!()),
            HashFormat::Scrypt => concat!(r"\$7", modular_tail!()),
            HashFormat::Sha1Crypt => concat!(r"\$sha1", modular_tail!()),
            HashFormat::Des => concat!(des_salt!(), des_block!()),
            HashFormat::BigCrypt => concat!(des_salt!(), "(?:", des_block!(), "){2,16}"),
            HashFormat::BsdiDes => concat!("_[./0-9A-Za-z]{8}", des_block!()),
        }
    }

    /// Where the format is found in free text.
    pub fn detection(self) -> Detection {
        match self {
            HashFormat::Des | HashFormat::BigCrypt | HashFormat::BsdiDes => {
                Detection::CredentialContext
            }
            HashFormat::Md5Crypt
            | HashFormat::Bcrypt
            | HashFormat::NtHash
            | HashFormat::Sha256Crypt
            | HashFormat::Sha512Crypt
            | HashFormat::Yescrypt
            | HashFormat::GostYescrypt
            | HashFormat::Scrypt
            | HashFormat::Sha1Crypt => Detection::Anywhere,
        }
    }
}

/// The formats whose [`Detection`] is one of `detections`, as one
/// non-capturing alternation.
pub fn hash_alternation(detections: &[Detection]) -> String {
    let formats: Vec<&str> = HashFormat::ALL
        .iter()
        .filter(|f| detections.contains(&f.detection()))
        .map(|f| f.pattern())
        .collect();
    format!("(?:{})", formats.join("|"))
}

/// A hash with no `$id$` prefix, the whole of a password field once its
/// lock-marker run is taken off (the shadow pass and redaction's account rows).
static WHOLE_FIELD_UNPREFIXED_HASH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^{}$",
        hash_alternation(&[Detection::CredentialContext])
    ))
    .expect("unprefixed hash regex")
});

/// Whether `text` is a password hash: a `$` prefix, as the shadow pass has
/// always read one, or an unprefixed format whole.
pub fn is_password_hash(text: &str) -> bool {
    text.starts_with('$') || WHOLE_FIELD_UNPREFIXED_HASH.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each format's own regex accepts its made-up hash whole, and the
    /// unprefixed ones reject a word one character off their layout.
    #[test]
    fn each_hash_format_matches_its_own_encoding() {
        let cases = [
            (HashFormat::Md5Crypt, "$1$c2FsdA$Zq9mk1Lp4sR8tW1yZ0abc."),
            (
                HashFormat::Bcrypt,
                "$2x$10$Irf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4vDZdU",
            ),
            (HashFormat::NtHash, "$3$$c36327906f328db9759cee0efb1f3634"),
            (HashFormat::Sha256Crypt, "$5$rounds=5000$c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::Sha512Crypt, "$6$c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::Yescrypt, "$y$j9T$c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::GostYescrypt, "$gy$j9T$c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::Scrypt, "$7$CU..../....c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::Sha1Crypt, "$sha1$40000$c2FsdA$Zq9mkTW1yZ0"),
            (HashFormat::Des, "Xy7G.Aadn.We."),
            (HashFormat::BigCrypt, "Xy7G.Aadn.We.Qp3rStUvWxk"),
            (HashFormat::BsdiDes, "_J9..abcdwjMvxhwJUuk"),
        ];
        assert_eq!(cases.len(), HashFormat::ALL.len());
        for (format, hash) in cases {
            let whole = Regex::new(&format!("^(?:{})$", format.pattern())).unwrap();
            assert!(whole.is_match(hash), "{format:?}: {hash}");
        }
        for (format, near_miss) in [
            (HashFormat::Des, "Xy7G.Aadn.We"),
            (HashFormat::Des, "Xy7G.Aadn.WeB"),
            (HashFormat::BigCrypt, "Xy7G.Aadn.We.Qp3rStUvWx"),
            (HashFormat::BsdiDes, "_J9..abcdwjMvxhwJUu"),
            (HashFormat::NtHash, "$3$$c36327906f328db9759cee0efb1f363"),
        ] {
            let whole = Regex::new(&format!("^(?:{})$", format.pattern())).unwrap();
            assert!(!whole.is_match(near_miss), "{format:?}: {near_miss}");
        }
    }
}
