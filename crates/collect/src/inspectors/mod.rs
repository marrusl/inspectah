pub mod config;
pub mod containers;
pub mod kernelboot;
pub mod modernization;
pub mod network;
pub mod nonrpm;
pub mod rpm;
pub mod scheduled;
pub mod selinux;
pub mod storage;
pub mod subscription;
pub mod units;
pub mod users;

/// The variable name a line of `NAME=value` text assigns, for a redaction
/// hint to print. `None` when the text before `=` is not a name, or there
/// is no `=` or no value after it: the line can then be the credential
/// itself (`password: hunter2`, or the end of a base64 value, `c2VjcmV0a2V5=`),
/// so a hint about it says so in fixed text and repeats none of it.
pub(crate) fn assigned_name(line: &str) -> Option<&str> {
    let line = line.trim_start().trim_start_matches(['"', '\'']);
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (name, value) = line.split_once('=')?;
    let name = name.trim();
    let starts_a_name = |c: char| c.is_ascii_alphabetic() || c == '_';
    let in_a_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    let named = name.starts_with(starts_a_name) && name.chars().all(in_a_name);
    let has_value = value
        .chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '=' | '"' | '\''));
    (named && has_value).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::assigned_name;

    #[test]
    fn a_name_is_read_only_from_an_assignment() {
        for (line, want) in [
            ("DB_PASSWORD=x", Some("DB_PASSWORD")),
            ("  export DB_PASSWORD = x", Some("DB_PASSWORD")),
            ("\"DB_PASSWORD=x y\"", Some("DB_PASSWORD")),
            ("rd.luks.key=/k", Some("rd.luks.key")),
            ("password: hunter2", None),
            ("password hunter2", None),
            ("password: hunter2=x", None),
            ("my key is hunter2 = x", None),
            ("c2VjcmV0a2V5=", None),
            ("\"c2VjcmV0a2V5==\"", None),
            ("2VjcmV0a2V5=x", None),
            ("=x", None),
        ] {
            assert_eq!(assigned_name(line), want, "{line:?}");
        }
    }
}
