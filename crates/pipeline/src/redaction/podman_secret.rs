//! podman's own `--secret`, whose argument names a stored secret and is no
//! credential itself (podman-run(1), podman-build(1)). Any other program's
//! `--secret` takes the secret in place.

use super::patterns::shell_words;

/// The options podman and buildah read in a `--secret` argument
/// (`NAME,type=env,target=VAR`; `id=NAME,src=FILE`).
const SECRET_OPTIONS: &[&str] = &[
    "id", "src", "source", "env", "type", "target", "uid", "gid", "mode",
];

/// The programs that read `--secret` as podman does.
const PROGRAMS: &[&str] = &["podman", "docker", "buildah"];

/// The words that can stand between the program and [`RUN_COMMANDS`].
const COMMAND_GROUPS: &[&str] = &["container", "service"];

/// The subcommands whose `--secret` takes a secret's bare name. A build's
/// always has `id=`.
const RUN_COMMANDS: &[&str] = &["run", "create"];

/// The quadlet key whose value is options for `podman run`.
const QUADLET_ARGS_KEY: &str = "PodmanArgs=";

/// podman's long options that take no argument after them (podman(1),
/// podman-run(1), podman-create(1)). Any other one without an `=` is read
/// as taking the next word.
const SWITCHES: &[&str] = &[
    "--detach",
    "--disable-content-trust",
    "--env-host",
    "--http-proxy",
    "--init",
    "--interactive",
    "--no-healthcheck",
    "--no-hostname",
    "--no-hosts",
    "--oom-kill-disable",
    "--passwd",
    "--privileged",
    "--publish-all",
    "--pull",
    "--quiet",
    "--read-only",
    "--read-only-tmpfs",
    "--remote",
    "--replace",
    "--rm",
    "--rmi",
    "--rootfs",
    "--sig-proxy",
    "--syslog",
    "--tls-verify",
    "--transient-store",
    "--tty",
    "--unsetenv-all",
];

/// The letters of podman's short options that take no argument.
const SWITCH_LETTERS: &str = "dDiPqrt";

/// How far back from a `--secret` its command is looked for. Past it the
/// argument is taken for a credential.
const COMMAND_MAX: usize = 4096;

/// Whether `value`, the argument of a `--secret` flag that starts at `flag`
/// in `content`, is a reference to a secret podman holds or reads. Two
/// forms are: one with podman's options in it (`id=token,src=/run/token`,
/// `db,type=env`), whatever the command, and a bare name where podman
/// itself reads it, among the options of its `run` or `create`. After the
/// image, `--secret` belongs to the program in the container, whose secret
/// it is. A command this cannot follow is not podman's.
pub(super) fn is_reference(content: &str, flag: usize, value: &str) -> bool {
    let value = value.trim_matches(['\\', '"', '\'']);
    let is_option = |part: &str| {
        part.split_once('=')
            .is_some_and(|(key, _)| SECRET_OPTIONS.contains(&key))
    };
    let mut parts = value.split(',');
    let first = parts.next().unwrap_or_default();
    let mut options = parts.peekable();
    let has_options = options.peek().is_some();
    if !options.all(is_option) {
        return false;
    }
    has_options || is_option(first) || podman_reads(command_before(content, flag))
}

/// The text of the command that `at` is in, up to it: from the start of
/// its line, or of the first line that `\` joins to it, and no more than
/// [`COMMAND_MAX`] bytes.
fn command_before(content: &str, at: usize) -> &str {
    let from = content.ceil_char_boundary(at.saturating_sub(COMMAND_MAX));
    let text = &content[from..at];
    let start = text
        .match_indices('\n')
        .rev()
        .find(|(newline, _)| {
            let line = &text[..*newline];
            !line.strip_suffix('\r').unwrap_or(line).ends_with('\\')
        })
        .map_or(0, |(newline, _)| newline + 1);
    &text[start..]
}

/// Whether the next option after `command`, the text before it, is one of
/// podman's own for `run` or `create`: every word since the subcommand is
/// an option or an option's argument, so the image is still to come.
fn podman_reads(command: &str) -> bool {
    let words = shell_words(&command.replace("\\\r\n", " ").replace("\\\n", " "));
    let program = words.iter().rposition(|word| {
        let name = word.rsplit(['/', '=', '(', '`']).next().unwrap_or(word);
        PROGRAMS.contains(&name)
    });
    let (mut words, mut in_run) = match program {
        Some(at) => (words[at + 1..].to_vec(), false),
        None => match command.trim_start().strip_prefix(QUADLET_ARGS_KEY) {
            Some(args) => (shell_words(args), true),
            None => return false,
        },
    };
    words.reverse();
    while let Some(word) = words.pop() {
        if word.starts_with('-') {
            if takes_next_word(&word) {
                words.pop();
            }
        } else if in_run {
            return false;
        } else if RUN_COMMANDS.contains(&word.as_str()) {
            in_run = true;
        } else if !COMMAND_GROUPS.contains(&word.as_str()) {
            return false;
        }
    }
    in_run
}

/// Whether podman reads the word after the option `option` as its
/// argument.
fn takes_next_word(option: &str) -> bool {
    if option.starts_with("--") {
        return !option.contains('=') && !SWITCHES.contains(&option);
    }
    // Short options in one word: the first that takes an argument has the
    // rest of the word as it, or the next word when nothing is left.
    let letters = &option[1..];
    letters
        .find(|letter| !SWITCH_LETTERS.contains(letter))
        .is_some_and(|at| letters[at..].chars().count() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each command up to its last word, a `--secret` argument, and
    /// whether that word names a podman secret.
    #[test]
    fn a_podman_secret_is_told_from_a_program_s_own() {
        for (command, value, reference) in [
            // podman's options say so by themselves.
            ("podman build ", "id=token,src=/run/token", true),
            ("buildah bud ", "id=token", true),
            ("PODMAN_CMD run ", "db,type=env,target=DB_PW", true),
            ("agent ", "hunter2,x=y", false),
            ("agent ", "hunter2,", false),
            // A bare name, where podman reads it.
            ("podman run ", "db", true),
            ("ExecStart=/usr/bin/podman run --rm -d ", "db", true),
            ("podman --log-level debug container create ", "db", true),
            ("docker service create --name web ", "db", true),
            ("podman run -dit -p 80:80 -v/a:/b --name web ", "db", true),
            ("podman run -e 'A=b c' ", "\"db\"", true),
            ("podman run \\\n  --rm \\\n  --name web \\\n  ", "db", true),
            ("podman run --secret one ", "two", true),
            ("PodmanArgs=--init ", "db", true),
            ("PodmanArgs=", "db", true),
            // Past the image it is the program's.
            ("podman run web ", "hunter2", false),
            ("podman run --rm web ", "hunter2", false),
            ("podman run -dit web agent ", "hunter2", false),
            ("podman run -p8080:80 web ", "hunter2", false),
            ("podman run --pull=always web ", "hunter2", false),
            // Another command, or another program on the line.
            ("agent ", "hunter2", false),
            ("podman exec web run ", "hunter2", false),
            ("podman run -d web; agent ", "hunter2", false),
            ("podman run --name web && agent ", "hunter2", false),
            ("podman run --rm\nagent ", "hunter2", false),
            ("Exec=agent ", "hunter2", false),
        ] {
            let content = format!("{command}--secret {value}\n");
            assert_eq!(
                is_reference(&content, command.len(), value),
                reference,
                "{content}"
            );
        }
        // A command that starts too far back is not followed.
        let far = format!("podman run {}", "-e A=b ".repeat(COMMAND_MAX));
        assert!(!is_reference(&far, far.len(), "db"));
    }
}
