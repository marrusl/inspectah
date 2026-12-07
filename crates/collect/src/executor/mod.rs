pub mod mock;
pub mod real;

/// The errors [`stderr_class`] names, each with the text a coreutils or
/// libc message carries for it, matched without regard to case.
const STDERR_CLASSES: &[(&str, &str)] = &[
    ("permission denied", "permission denied"),
    ("operation not permitted", "permission denied"),
    ("no such file or directory", "not found"),
    ("input/output error", "I/O error"),
    ("operation not supported", "not supported"),
];

/// What a command's stderr says went wrong, as one of a few fixed
/// classes, for a message that names a failure without quoting the
/// stderr, which can name paths or carry credentials. `None` when it
/// says none of them.
pub(crate) fn stderr_class(stderr: &str) -> Option<&'static str> {
    let lower = stderr.to_ascii_lowercase();
    STDERR_CLASSES
        .iter()
        .find(|(text, _)| lower.contains(text))
        .map(|&(_, class)| class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_class_names_known_errors_only() {
        let cases = [
            (
                "getfacl: /opt/app/secret: Permission denied\n",
                Some("permission denied"),
            ),
            (
                "stat: cannot stat '/x': No such file or directory",
                Some("not found"),
            ),
            ("getcap: /opt: Input/output error", Some("I/O error")),
            ("chown: Operation not permitted", Some("permission denied")),
            ("Error: something else https://u:p@h", None),
            ("", None),
        ];
        for (stderr, expected) in cases {
            assert_eq!(stderr_class(stderr), expected, "{stderr:?}");
        }
    }
}
