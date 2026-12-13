pub mod mock;
pub mod real;
pub mod rpmdb_guard;

/// The errors [`stderr_class`] names, each with the text a coreutils or
/// libc message reports for it, compared with a line's
/// [`reported_error`] without regard to case.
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
    let errors: Vec<&str> = stderr.lines().map(reported_error).collect();
    STDERR_CLASSES
        .iter()
        .find(|(text, _)| errors.iter().any(|error| error.eq_ignore_ascii_case(text)))
        .map(|&(_, class)| class)
}

/// The error a stderr line ends with, where the tools put it: the text in
/// the closing parentheses, as getcap writes it, or else the text after
/// the last `": "`, as coreutils and getfacl write it. A path earlier in
/// the line is never read, so error words in a file name cannot stand in
/// for the error reported after it.
fn reported_error(line: &str) -> &str {
    let line = line.trim();
    match line
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
    {
        Some((_, error)) => error,
        None => line.rsplit_once(": ").map_or(line, |(_, error)| error),
    }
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
            (
                "Failed to get capabilities of file '/opt/x' (Permission denied)\n",
                Some("permission denied"),
            ),
            // A path that holds an error's words does not override the
            // error the tool reports after it.
            (
                "stat: cannot stat '/var/lib/permission denied': No such file or directory",
                Some("not found"),
            ),
            (
                "Failed to get capabilities of file '/opt/permission denied' (Input/output error)",
                Some("I/O error"),
            ),
            (
                "getfacl: /srv/no such file or directory/x: Is a directory",
                None,
            ),
            ("Error: something else https://u:p@h", None),
            ("", None),
        ];
        for (stderr, expected) in cases {
            assert_eq!(stderr_class(stderr), expected, "{stderr:?}");
        }
    }
}
