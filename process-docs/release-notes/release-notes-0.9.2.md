# Release Notes: v0.9.2

## What's new in v0.9.2

**Re-scan every host and aggregate fleets again.** The snapshot schema is now
45, up from 44, and snapshots, saved refine sessions and aggregates from earlier
releases do not load.

This release redacts credentials that earlier releases missed, fixes images
where `sshd` or Apache did not start, runs no command on programs that no
package owns, and brings refine's fleet view much closer to the single-host one.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0.

- **Programs that no package owns are listed as `ELF binary`**, with no language
  or version. Static libraries (`.a`) are no longer listed.
- **A proxy password has a numbered placeholder** in the snapshot and reports,
  `REDACTED_PASSWORD_1` where it was `[REDACTED]`, and its finding has another
  pattern and source.
- **The refine API changed**, for anyone who scripts it. Unit rows send a reason
  and commands in place of comment text, and the lists of versions to review,
  fleet zones, compose version hashes and some Non-RPM Software IDs have new
  forms. The
  [changelog](https://github.com/marrusl/inspectah/blob/main/CHANGELOG.md) lists
  each field under `Breaking:`.

### Security

**Re-scan, review export bundles you shared earlier, and replace every
credential you find in one.**

Earlier releases, v0.9.1-beta.5 included, could ship credentials in these forms
in the snapshot and the exported files, many of them in the image too.

In these, `secrets-review.md` said a value was replaced although it, or part of
it, was still in the export:

- **A credential after its scheme**, as in `API_TOKEN: Bearer abc`. Only the
  scheme was replaced.
- **A YAML block under a credential key**, such as `db_password: |`. Only the
  `|` was replaced.
- **A value that a report copies from a configuration file**, such as a proxy
  line, an `/etc/hosts` comment or a timer or quadlet setting. The file was
  redacted, but the snapshot, Containerfile, kickstart file or audit reports
  could still hold the value.
- **A compose file under `/etc`.** The `compose/` copy was redacted, but the
  `config/` copy, the image and the snapshot could hold the value as written.

These were not listed at all:

- **Values under upper-case names ending in `_AUTH`**, such as `QUEUE_AUTH`,
  outside compose files.
- **`Authorization: Basic` headers.** `Bearer` and `Basic` values now both become
  `REDACTED_HTTP_CREDENTIAL_<N>`.
- **A `value: |` block** after `- name: DB_PASSWORD`.

Also, **a token in a mounted URL**, such as `?token=...`, stayed in the snapshot,
and for some mounts in the audit reports and kickstart file.

Redaction still misses some forms. See
[Known limitations](#known-limitations).

### Images that did not start services

- **No ssh logins.** With a custom authselect profile, or on RHEL 10 an
  `/etc/nsswitch.conf` that authselect does not manage, the image did not find
  most of its own accounts and `sshd` did not start. The Containerfile now adds
  `altfiles` where it is missing and stops the build if a test lookup fails.
- **Apache did not start** on an image from a host with `mod_ssl`'s default
  certificate, because the export had the certificate without its key. The
  certificate is now left out and the image makes a new pair. Deliver your own
  certificate at that path with its key when you deploy.

### What a scan reads and runs

- **No commands on programs that no package owns.** The scan reads 8 bytes to
  tell a program from another file. With `--include-unmanaged` it runs no command
  on the files it lists, but still reads each in full to keep private keys out.
- **Packaged `/opt` directories are left alone.** When a package installed a file
  under `/opt/<name>`, programs there are not listed, including ones you added
  yourself. `--include-unmanaged` still lists them.
- **Programs in Python environments and container images are no longer
  listed.** An environment keeps its own row. `--scan-path` on containers storage
  scans it.
- **FIFOs and sockets** no longer hang or end an `--include-unmanaged` scan.

The scan still runs host tools such as `rpm` and `dnf`, and security software may
still report it. See
[What a scan reads and runs](https://github.com/marrusl/inspectah/blob/main/docs/reference/inspector-coverage.md#what-a-scan-reads-and-runs).

### Fleets in refine and aggregate

- **Controls that only a single host had:** "Exclude all", Reset to defaults
  (which cannot be undone), the "Not carried" packages, RPM labels and uploads,
  and the `tmpfiles.d` owner notice. One uploaded RPM for a package and
  architecture serves every host.
- **Disagreements are easier to find.** With three or more hosts, rows whose
  hosts differ are in the first group, which starts open, not under "Consensus".
  One count covers every item with a version to choose, and a row says when its
  hosts could not be fully compared.
- **Compose files are compared by their full text.** Before, only images were
  compared, so hosts that differed in ports, volumes or environment were merged
  and all but one host's settings were lost.
- **Merge fixes.** `aggregate` keeps every version lock, no longer refuses hosts
  of one architecture over their i686 packages, and lists every language
  environment with its versions.
- **Keyboard and screen readers.** Each list of rows has one Tab stop, Space
  includes or excludes a row, and rows are read as lists. See
  [the keys](https://github.com/marrusl/inspectah/blob/main/docs/how-to/review-and-refine.md#move-through-an-aggregates-rows).

### Units, scheduled tasks and other fixes

- **Unit notes say what to do**, and a unit that is not carried says why, with
  the commands to run.
- **Suggested commands are safer.** The Containerfile no longer suggests masking
  `/var`, which can stop an image from booting, and its line that removes a
  unit's link no longer fails the build.
- **Missing packages are named before export**, when you include one that has no
  repository or RPM.
- **Packages for another architecture** install as that build, not the host's
  native one.
- **The HTML report lists files left out as machine state**, such as SSH host
  keys.
- **Two files the running system writes** are no longer carried:
  `audit.rules.prev` and podman's `systemd-*.json` network files.

### Known limitations

- **Redaction finds only known patterns.** Read the exported files before you
  share them. `mysql -pBirch9`, `curl -u user:password` and abbreviations such as
  `DB_PWD` are not recognized.
- **Most quoted keys are not recognized.** A double-quoted key with a
  double-quoted value, as JSON writes it, is redacted. With single quotes, an
  unquoted value or a block, as in `"db_password": |`, the credential stays and
  is not listed. See the
  [redaction reference](https://github.com/marrusl/inspectah/blob/main/docs/reference/inspector-coverage.md#redaction-engine).
- **A redacted quoted, JSON or XML value can lose its closing quote or tag**, and
  so can a YAML list item such as `- "DB_PASSWORD=x"`. The password is removed.
  Restore the quote or tag by hand.
- **The image's account check looks up only `bin`**, so it does not prove that
  every account is found.
- **RHEL 9: hand edits to an `/etc/nsswitch.conf` that authselect does not manage
  are not carried**, and the scan cannot detect them. Add the file yourself, with
  `altfiles` on the `passwd:` and `group:` lines.
- **A RHEL 10 image build can stop over account IDs** that the base gives to
  other accounts, `systemd-oom` for example. The message names the account and
  says what to edit, such as a file under `sysusers/`: pick a free ID there,
  then build again. See
  [Check the base image](https://github.com/marrusl/inspectah/blob/main/docs/how-to/build-bootc-image.md#check-the-base-image).
- **Fedora: dnf 5 history and installed groups are not read.** Nothing warns
  about it, so no orphaned configs or package groups does not mean there are
  none. `/etc/dnf/versionlock.toml` is carried but not recognized as a version
  lock. RHEL and CentOS Stream use dnf 4 and are not affected.
- **Vendor user units enabled for every user are not covered.** Enable them in
  the Containerfile by hand.
- **Some key settings always need review.** A `key=` setting in kernel module or
  initramfs config is flagged in the secrets review, and the scan is labelled
  partially redacted, even when the value was replaced.
- **Two exports of one scan are not identical archives.** The snapshot inside is
  the same, but the archive's file times differ.

### Schema version

Schema version is **45**, up from 44 in v0.9.1-beta.5. Earlier snapshots do not
load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.1-beta.5...v0.9.2
