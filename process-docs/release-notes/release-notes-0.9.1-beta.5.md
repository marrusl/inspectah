# Release Notes: v0.9.1-beta.5

## What's new in v0.9.1-beta.5

**Re-scan every host and aggregate fleets again.** The snapshot schema is now
44, and snapshots, saved refine sessions and aggregates from v0.9.1-beta.4 and
earlier do not load.

This release is mostly about secrets. Many more kinds are redacted, reports no
longer count a flagged finding as redacted, and a `--no-redaction` scan now lists
the secrets it leaves in place. Cron jobs now stay in cron, and refine shows what
the image does with each scheduled task.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Re-scan each host,
and aggregate again for a fleet, before using anything below.

- **Cron jobs are no longer converted to systemd timers.** A cron file under
  `/etc` is carried as a configuration file, as before. A personal crontab in
  `/var/spool/cron` is now carried in the image and copied there at boot. In
  refine, Scheduled Tasks has a switch for each one that can be carried, and the
  Containerfile says why another cannot.
- **Converted timers are gone from the snapshot and the refine API.** The
  snapshot has no `generated_timer_units`, and the view response sends
  `cron_files` and `local_timers` in place of `generated_timers`. In
  `/api/snapshot/sections`, the `scheduled_tasks` rows are now in `subsections`,
  not `items`.
- **Vendor tokens have finding names of their own.** A GitHub token's finding
  `pattern` is `github_token`, where it was `genericcredential`, and its
  placeholder is `REDACTED_GITHUB_TOKEN_<N>`. A vendor token under a known key,
  such as `token=ghp_...`, is named for its vendor too, where it was `password`.
- **A finding's `kind` has new values.** In the snapshot it can now be `removed`
  or `kept`, where both were `inline`.
- **An unredacted export says so in its name.** Scans run with `--no-redaction`,
  aggregates with such a host and refine exports of either now end in
  `-UNREDACTED`, both the file name and the directory inside, unless `-o` names
  the file. Their README, audit reports and secrets review open with a warning.
- **A repository's package counts are replaced in the refine API.** Each
  `repo_groups` entry sends `listed_count`, `listed_included` and
  `dependency_count` in place of `effective_member_count`, `effective_included`
  and `effective_unlisted`. Including a repository that is already carried gets
  422.

### Security

**Re-scan, and review scan bundles you shared earlier.** Change every password
you find in one, and revoke every token, key and registry login.

Earlier releases could ship these in the snapshot and exported files, some of
them in the image too:

- **Vendor credentials with no known key in front.** GitLab, OpenShift, Vault,
  Slack and Artifactory tokens, Slack webhook URLs, JWTs, `Bearer` header values
  and age secret keys, comments included. More AWS key IDs are found too.
- **Secrets after a command-line flag.** `--password x`, `--client-secret x`,
  `--access-key x`, `--passphrase x`, `--token x`, `--api-key x` and flags like
  them, in units, timers, cron jobs, quadlets, compose files and scripts.
- **More key names.** camelCase names such as `dbPassword`, `clientSecret` and
  `accessKey`; `PGPASSWORD`, `MYSQL_PWD`, `passphrase`, `apikey`, `x-api-key`,
  `authToken` and names ending in `_pass`; the values after `bindpw`, `rootpw`
  and `requirepass`; and `- name: DB_PASSWORD` with `value:` on the next line in
  a Kubernetes or quadlet YAML file.
- **Passwords with spaces.** Only the first word was redacted in a quoted
  assignment, such as `Environment="DB_PASSWORD=two words"`, and in a variable
  line of `/etc/crontab` or `/etc/cron.d/`.
- **Registry logins.** The `auth` value in `/etc/containers/auth.json`,
  `/etc/ostree/auth.json` and files like them is now redacted, as are
  `identitytoken`, `registrytoken` and a whole login file in base64.
- **Mount passwords.** `pass=`, `password2=` and `pass2=` in `/etc/fstab`, the
  mount table and `.mount` units, and a login after `credentials=` in a `.mount`
  unit.
- **Cut-off private keys.** A key with no `-----END` line in a file under `/etc`.
- **Notes about a possible secret.** Some repeated the value itself, such as
  `credentials=user:hunter2` in `/etc/fstab`.
- **Plain systemd credentials.** A file directly in `/etc/credstore/` shipped
  unchanged and unlisted. Its text is now replaced whole and listed. A bare
  password in a subfolder is still not recognized, nor is one carried under
  another path through a link. Files over 256 KiB or not UTF-8 are not
  carried or listed as configuration files.

### Working with secrets

A `--no-redaction` scan still replaces nothing, and `secrets-review.md` now lists
what the patterns find: the file, the line and the kind, with how to move each
one out. It does not hold the values. You can refine and build from this one
scan, then clean up the export. See
[Use real values first](https://github.com/marrusl/inspectah/blob/main/docs/how-to/review-and-refine.md#use-real-values-first).

The list is not complete: a secret in a form inspectah does not know is not in
it. You do not need a second scan for the list. A redacted scan of the same host
is still useful when you want an export with those values taken out, but refine
decisions do not carry over between the two.

A new guide, [Move a Secret Out of a Config File](https://github.com/marrusl/inspectah/blob/main/docs/how-to/move-secrets-out.md),
takes a password out of the image and hands it to the service with systemd
credentials, typed on each machine or fetched from a secret server.

### Redaction leaves more of a file intact

Each of these changed a file that had nothing to hide, or took more than the
secret:

- **Sudo rules** with a `PASSWD:` tag keep their commands.
- **NSS files** keep their `passwd:` line, including the stock
  `user-nsswitch.conf` on RHEL 9.
- **Scripts** keep `$(cat FILE)`, `${NAME}` and the `read -p "Password: "`
  prompt. Any other command after a password key is still replaced, and one
  that spans lines or is very long may be replaced only in part. Check that
  line for what is left, and restore the command by hand.
- **Quoted commands and lists** keep the text after a `--password=` value.
- **Certificates** stay in place. Private keys beside them are still redacted.
- **A key followed by `::`**, as in an authselect profile's README, and the name
  in a quadlet's `Secret=` are left as written.

### Secrets review and reports

- **Counts are honest.** `README.md`, both audit reports and `secrets-review.md`
  now say how many findings were replaced, removed, left out of the image, kept
  because of `--preserve`, or are for you to check.
- **The review points at the right place.** It names the file a sudo rule or
  service command is in, lists every replaced value in a compose file, and gives
  a flagged finding's reason.
- **A private key no longer stops the scan.** With `--include-unmanaged`, a
  `.env`, compose or quadlet file, or a program, under `/opt`, `/srv` or
  `/usr/local` that holds one is left out and named in the audit report.

### Scheduled tasks

- **Refine says what the image does with each task.** Cron jobs, at jobs, local
  timers and packages' own tasks are in four groups. "Nothing runs it" marks a
  copied cron file that no cron in the image runs.
  Users created only at provisioning are named: cron skips their jobs until then.
- **Files cron ignores are no longer listed**, such as `backup~` in
  `/etc/cron.d`, and the image no longer runs their jobs.
- **Jobs that start with `-` are checked for credentials.**

### Refine

- **A repository's switch says whether the image has it.** A repository with
  dependencies, such as EPEL on a default scan, read as off, and the first click
  wrote every dependency into `dnf install`.
- **A changed row shows its new state at once**, and focus stays where you put
  it, including on a repository's switch.
- **Systemd unit rows are easier to read.** A unit whose command the export
  leaves out is marked "Not carried", and search matches what each row shows.
- **The first Ctrl-C starts stopping `inspectah refine`**, also while the server
  is busy.

### Known limitations

- **Redaction finds only known patterns.** Read the exported files before you
  share them. Short options such as `mysql -pBirch9`, `curl -u user:password`
  and abbreviations such as `DB_PWD` are not recognized. See the
  [redaction reference](https://github.com/marrusl/inspectah/blob/main/docs/reference/inspector-coverage.md#redaction-engine)
  for the full list.
- **A redacted quoted, JSON or XML value can lose its closing quote or tag.**
  Restore it by hand in the exported file.
- **Fedora: dnf 5 history and installed groups are not read.** Nothing warns
  about it, so a Fedora scan that lists no orphaned configs and no package groups
  does not mean the host has none. `/etc/dnf/versionlock.toml` is carried as a
  config file but is not recognized as a version lock. RHEL and CentOS Stream use
  dnf 4 and are not affected.
- **Vendor user units enabled for every user are not covered.** Only an
  administrator's units in `/etc/systemd/user/` keep their enablement. Enable the
  others in the Containerfile by hand.
- **Some key settings always need review.** A bare `key=`, or one such as
  `rd.luks.key=/keyfile`, in kernel module or initramfs config is always flagged
  in the secrets review, and the scan is labelled partially redacted, even when
  the value was already replaced.
- **Two exports of one scan are not identical archives.** The snapshot inside is
  the same byte for byte, but the archive's file times differ.

### Schema version

Schema version is **44**, up from 42 in v0.9.1-beta.4. Earlier snapshots do not
load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.1-beta.4...v0.9.1-beta.5
