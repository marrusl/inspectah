# Image Delivery Puts Kept SSH Keys Into the Image

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-18 |
| Status | Proposed. § 10 lists the open questions. |
| Scope | Under Image delivery, each SSH key a scan kept with `--preserve ssh-keys` reaches the user's `authorized_keys` on the first boot of a machine built from the image. The tmpfiles file that carries the keys, the Containerfile lines and comments, the audit and refine notice, the refine view fields, tests, docs. |
| Out of scope | Provisioning delivery, which is unchanged. Key refresh, rotation or removal on later image updates. Keys for users whose home the image does not create. Root, which the collector never records (uids 1000 to 59999 only). |
| Decision it implements | Image delivery puts kept SSH keys into the image (Mark Russell, 2026-12-18). |
| Changes | Reverses, for Image delivery only, the 2026-11-21 rule that `authorized_keys` is left to provisioning and SSH keys are never part of the image (`process-docs/specs/implemented/2026-11-21-users-block-home-and-groups.md`, Decision row and § 6 item 6; Mark Russell, 2026-11-21). |
| Verified | Code read at inspectah `3570de886` (2026-12-18). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. Claims about systemd-tmpfiles, sshd and bootc are marked **recalled** where they were not checked; § 8 lists the real-host checks. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Why

Image delivery is an exploration and test feature, not a production path: only test machines should be built this way. On a test machine, logging in with your key on the first boot of the built image is a convenience worth having, and today it is missing. The image creates the users, but their keys only reach `inspectah-users.ks` and `inspectah-users.toml`, so a tester who builds and boots the image without a kickstart cannot log in by key.

Keys changing, rotating or being refreshed on later image updates is not a concern for non-production machines (Mark Russell, 2026-12-18). This design does not handle refresh, rotation or removal, and adds no caveat about them beyond the existing "not for production" warning.

## 2. What the code does today

- **Collection.** Keys are kept only with `--preserve ssh-keys` (or `all`); `--no-redaction` alone keeps none (`crates/cli/src/commands/scan.rs:537`, `:693`). `collect_ssh_keys` (`crates/collect/src/inspectors/users.rs:656`) reads `<home>/.ssh/authorized_keys` for each recorded user and, when keeping, stores each non-blank, non-comment line, trimmed, in the user's `ssh_keys`; `ssh_key_count` is always set. The snapshot carries `preserved_ssh_keys` (`crates/core/src/snapshot.rs:94`).
- **Kickstart and blueprint.** `render_kickstart` writes an `sshkey --username=<u> "<key>"` line per kept key, refusing one that `double_quoted_word_refusal` rejects with a FIXME (`crates/pipeline/src/render/users.rs:1015-1029`). The blueprint writes the first key as `key = ` and a NOTE for the rest (`users.rs:1166-1176`). Both run under either delivery.
- **The Containerfile users block** (`ContainerfileUserPlan`, `users.rs:1264`; `body`, `:1614`) writes, under Image delivery: the intro comments (`DELIVERY_COMMENT`, which already says Image delivery "is for testing, not recommended for production"), group and `useradd` lines, a `chpasswd -e` line under a `# WARNING: Embedding password hashes` comment (`chpasswd_lines`, `:1728`), the home tmpfiles lines written by `RUN printf ... > /usr/lib/tmpfiles.d/inspectah-users.conf` (`home_lines`, `:1766`; `USERS_TMPFILES_CONF`, `:1199`), and the keys comment (`keys_lines`, `:1810`): `KEYS_COMMENT` ("SSH keys are not part of this image ..."), `KEPT_KEYS_COMMENT` when any user's keys were kept, and one count line per user with keys.
- **Hash notice.** `preserved_hash_in_image(snap)` (`users.rs:1232`, from `writes_preserved_hash`) is the one source for `PRESERVED_HASH_NOTICE` in the audit report (`audit.rs:1815`), the HTML report (`report.rs:1151`), and refine's view field `preserved_hash_in_image` (`crates/refine/src/projection/decisions.rs:96`, `crates/web/src/web_types.rs:858`), which `UsersGroupsSection.tsx` shows as an inline English alert.
- **Precedent for a staged file.** The kernel arguments file is staged under `config/` and copied by path (`containerfile.rs:2615-2626`).

## 3. Mechanism

### Options

**A. tmpfiles lines in `inspectah-users.conf` (recommended).** Beside each user's existing home line, add the `.ssh` directory and an `f` line whose argument is the user's keys:

```
d /var/home/alice 0700 alice alice -
d /var/home/alice/.ssh 0700 alice alice -
f /var/home/alice/.ssh/authorized_keys 0600 alice alice - ssh-ed25519 AAAA... alice@host\nssh-rsa AAAA... alice@laptop
```

`f` writes its argument only when it creates the file (**recalled**, `tmpfiles.d(5)`), so the keys land on first boot and a later edit by the user, or an `sshkey` line from the kickstart at install, is left alone. The file is real content in the user's real home, with the ownership and modes sshd's StrictModes wants, and it behaves like a provisioned host's. It reuses the block's existing home mechanism and puts nothing under `/var` at build time.

**B. Write `authorized_keys` into `/var/home` in the Containerfile.** Rejected. This is what the 2026-11-21 spec removed: `/home` is a symlink to `var/home` and `/var/home` does not exist on the base (measured then), bootc unpacks image `/var` only at install, and `bootc container lint`'s `var-tmpfiles` check warns about `/var` content no tmpfiles line covers (**recalled**). It fails criterion 2 and contradicts "homes are made at boot."

**C. An sshd drop-in reading keys from `/usr` or `/etc`.** For example `AuthorizedKeysFile .ssh/authorized_keys /usr/share/inspectah/ssh/%u` in `/etc/ssh/sshd_config.d/`. Lint clean and works every boot, but it changes sshd's configuration for every user, and sshd takes the first value it reads for a keyword (**recalled**), so a migrated drop-in that sorts earlier and sets `AuthorizedKeysFile` silently disables it. The keys are root-owned files the user cannot edit, unlike any provisioned host. More moving parts than A for no gain that matters here.

### Criteria, for A

1. **Works on first boot.** `systemd-tmpfiles-setup.service` runs early in boot, before sshd (**recalled**). The home and `.ssh` lines create the parents with the right owner; tmpfiles applies lines in path order, so a parent is created before its children (**recalled**).
2. **Lint.** The image gains only a file under `/usr/lib/tmpfiles.d/`, as today. No new warning expected; `users_build_test.rs` already runs `bootc container lint` on every case.
3. **Readable Containerfile.** The block already writes this file. With key lines the content is long and multi-line, so the export stages the file and the Containerfile copies it (§ 4).
4. **Ownership, modes, SELinux.** tmpfiles sets owner and mode on each line. It labels what it creates from the policy (**recalled**); on bootc the policy maps `/var/home` to `/home` so `.ssh` gets `ssh_home_t` (**recalled**). sshd resolves `/home/alice` through the symlink; its StrictModes walk checks `/var/home`, `/var` and `/`, all root-owned (**recalled**). All three are real-host checks.

### Writing the argument

The argument is the rest of the line after the age field, read literally except for C escapes and `%` specifiers (**recalled**). Each key is therefore built, not copied verbatim:

- refused, with a FIXME in the file's place in the Containerfile comment (§ 5), if it holds any control character (U+0000 to U+001F, U+007F) or is empty;
- `\` becomes `\\`, `%` becomes `%%`;
- the user's keys are joined with `\n`.

Quotes, spaces and key options (`from="..."`, `command="..."`) pass through as written. The `f` line is written only for a user with at least one accepted key and a home rule of `Tmpfiles`.

Type sketch, in the style of the plan's other proved fields:

```rust
/// One kept key, proved to fit a tmpfiles argument: no control
/// characters, `\` and `%` escaped.
struct TmpfilesKey(String);

enum PlannedKey {
    Line(TmpfilesKey),
    /// Why the key cannot be written: a FIXME, no line.
    Refused(&'static str),
}

// PlannedUser: `keys_kept: bool` becomes
keys: Vec<PlannedKey>,
```

This moves the `authorized_keys` content out of `process-docs/skills/instruction-line-values.md` § Out of Scope ("verbatim snapshot file contents are copied, not built"): it now goes on a line-structured file, so a line break in a snapshot's key would add a tmpfiles directive. The refusal above is that rule's proof.

## 4. The Containerfile under Image delivery

**Options for writing the file.**

- **(a) Always stage it (recommended).** The export stages `config/usr/lib/tmpfiles.d/inspectah-users.conf` with the home lines and any key lines, and the block writes `COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/` where the `printf` is today. One path, as the kernel arguments file does.
- **(b) Stage only when there are keys.** Keeps today's `printf` output byte for byte on scans without keys, at the cost of two code paths for one file.

With (a), the block reads:

```
# Home directories are created at boot by systemd-tmpfiles, not in the image.
# tmpfiles resets their owner and mode on every boot; to change that on one
# host, put a file named inspectah-users.conf in /etc/tmpfiles.d/.
# The first boot also writes each user's authorized_keys with the SSH keys
# this scan kept.
COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/
```

The last two comment lines appear only when the file has a key line. `KEPT_KEYS_COMMENT` goes away.

**The keys comment** now lists only users with keys on the host whose keys are not in the image (redacted scan, home not created, or every key refused):

```
# These users' SSH keys are not in this image. Provision them at install time
# with kickstart (sshkey --username=<user>), cloud-init, or a systemd credential.
# bob had 2 keys in /home/bob/.ssh/authorized_keys on the host.
```

When the scan kept no keys (`preserved_ssh_keys` false), one more line follows the first two: `# Scan with --preserve ssh-keys to put them in the image.` A refused key adds `# FIXME: SSH key for user <u> not in the image: the key <why>: <sanitized key>`, as the kickstart's FIXME does. `KEYS_COMMENT` is rewritten to the two lines above.

No new WARNING comment. `DELIVERY_COMMENT` already says the image is for testing, which is the only caveat this change carries. The `chpasswd` WARNING is unchanged.

Fleet: the keys follow the home lines wherever the block writes them (after the packages when the accounts phase runs first). No other fleet handling.

## 5. Notices in the audit, HTML report and refine

One notice kind, extended from the hash notice. Replace `preserved_hash_in_image(snap) -> bool` with:

```rust
/// What the Image-delivery users block writes into the image that a scan
/// kept with Preserve. The one source for the audit, HTML report and
/// refine notice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CredentialsInImage {
    /// A preserved crypt hash goes on the `chpasswd` line.
    pub hashes: bool,
    /// A kept key goes on an `f` line.
    pub keys: bool,
}

pub fn credentials_in_image(snap: &InspectionSnapshot) -> CredentialsInImage;
```

- **Audit and HTML report.** When `hashes` alone: `PRESERVED_HASH_NOTICE` as today. When `keys` is set, the notice says each SSH key kept with Preserve is in the image and to build only test machines from it; with `hashes` too it keeps the existing "anyone who can pull the image can read it" sentence for the hashes. These are rendered report text, as the hash notice is today.
- **Refine.** The view field `preserved_hash_in_image: bool` becomes `credentials_in_image: CredentialsInImage`. The alert's text moves to the UI catalog under key `credentials_in_image`, with a `label`, and a `sentence` whose `{what}` variant (`hashes`, `keys`, `hashes_and_keys`) the UI picks from the two flags. No prose in the API.

## 6. Kickstart and blueprint under Image delivery

Unchanged: they still write `sshkey` lines and `key =`. They are the provisioning artifacts of the same export, and `DELIVERY_COMMENT` says they still create the users at provisioning. A machine installed from the image with that kickstart gets the keys from `sshkey` at install, and tmpfiles' `f` then finds the file present and leaves it alone, so nothing doubles.

## 7. The "user cannot log in" view field

A 2026-12-17 UX consult proposed an inline warning under the Image choice when a user the image creates has no password, backed by a view field derived from `ContainerfileUserPlan`. With keys in the image the condition becomes "no password and no key in the image."

```rust
/// Users the Image-delivery block creates that get neither a password
/// hash on the `chpasswd` line nor an `authorized_keys` line, in plan
/// order. Empty under Provisioning.
pub image_users_without_login: Vec<String>,
```

Derived by `ContainerfileUserPlan::users_without_login()`: accepted users whose `password` is `None` or `NotCrypt` and who have no `PlannedKey::Line` with a `Tmpfiles` home rule. A pub fn `image_users_without_login(snap)` in `render/users.rs` feeds the view, as `credentials_in_image` does. Account names are data, not prose; the count goes into the catalog sentence.

Wording assumptions in the consult that change:

- The proposed body sentence "SSH keys never go into the image, only into the kickstart" is now false. The fix it offers becomes: set a password, or rescan with `--preserve password-hashes,ssh-keys`.
- The title becomes "no password or SSH key" rather than "no password".
- Its state row "Keys kept, hashes not: same as redacted" no longer holds: a user whose kept keys are written draws no alert.
- Its strongest-case paragraph named exactly this change as what would move the condition; it has happened.

A related 2026-12-17 docs and strategy consult changes too: its fact 2 ("SSH keys never enter the image, preserved or not") and its suggested UI intent sentence ("SSH keys are never in the image") are now wrong for Image delivery; its "the real gap is keys" closes for an image-only test with `--preserve ssh-keys`; its how-to option B now gives key login in the test image, and its advice to point testers at kickstart, bootc-image-builder or cloud-init for keys applies to Provisioning only.

## 8. Tests and checks

**Unit and snapshot (`crates/pipeline/src/render/users.rs`, `crates/pipeline/tests/users_render_test.rs`).**

- The tmpfiles file: `.ssh` `d` line and `f` line per user with kept keys; several keys joined with `\n`; `\` and `%` escaped; a key with a control character refused with the FIXME and no `f` line; a user whose home rule is `Exists` or `NotCreated` gets no key lines and appears in the keys comment.
- The Containerfile: the `COPY` line replaces the `printf` (or, under § 4 (b), only when keys); the two extra home comment lines only with a key line; the rewritten keys comment and the `--preserve ssh-keys` line only when `preserved_ssh_keys` is false. Update the existing tests that assert `KEPT_KEYS_COMMENT` (`users.rs` around `:2211`) and the `printf` tmpfiles line (around `:2240`).
- `credentials_in_image` replaces the three `preserved_hash_in_image` table tests (`users_render_test.rs` around `:941`, `:1063`, `:1139`), each gaining key cases.
- `image_users_without_login`: no password and no keys; keys only; password only; refused key only; Provisioning gives empty.
- Kickstart and blueprint output unchanged under Image: an assertion that the `sshkey` lines still appear.
- Insta snapshots of an Image-delivery Containerfile change; review the diff.

**Refine and web.** `crates/refine/tests/users_integration_test.rs` (around `:390`), the adapter and `web_types` field rename, the e2e JSON fixtures that carry `preserved_hash_in_image` (about two dozen under `crates/web/ui/e2e/fixtures/`), `emptyView.ts`, and vitest for the alert's three variants.

**`users_build_test.rs` (ignored, podman).** Add a key case: a `spec_host()` user with two keys, one with a `%` in its comment and one with a `from="..."` option. After the build, the existing `systemd-tmpfiles --create` script also prints `stat -c '%a %U %G'` for `.ssh` and `authorized_keys` and the file's content; assert `700`/`600`, owner, and the exact key lines. This runs the target release's own systemd-tmpfiles, so it proves the parsing and escaping claims of § 3 for that release. The lint step there covers criterion 2.

**Real-host check** (`process-docs/skills/real-host-validation-runs.md`, the preserved-scan step around lines 106-125). "Keys do not go into the image" turns around: the users block has the `COPY` of `inspectah-users.conf` and no "not in this image" comment for `appuser`; the staged file has an `f` line for `appuser`'s key; `inspectah-users.ks` still has its `sshkey` line. Then install the image (a `to-disk` path in that skill) and, on first boot, check:

1. `ssh -i <appuser's planted key> appuser@<vm>` logs in without a password.
2. `ls -lZd /var/home/appuser/.ssh /var/home/appuser/.ssh/authorized_keys` shows `0700`/`0600`, owner `appuser`, label `ssh_home_t`.
3. `bootc container lint` on the build shows no warning beyond the run's known ones.
4. Ran on RHEL 9 and RHEL 10 both: RHEL 9's older systemd is the one most likely to differ in tmpfiles argument handling.

**Claims that need the real host:** tmpfiles `f` writes only on create and appends a newline (§ 3); argument is read to end of line with C escapes and `%` specifiers; parents created in path order; tmpfiles-setup runs before sshd; the `ssh_home_t` label on `/var/home/*/.ssh`; sshd's StrictModes walk accepting a home reached through the `/home` symlink; no new lint warning. The build test settles the first two per release; the rest need a booted install.

## 9. Docs, skills, CHANGELOG, schema

- `docs/how-to/review-and-refine.md` (around `:611-618`): under Image, kept keys are in the image and written to `authorized_keys` on first boot; the "provision them at install time" advice stays for Provisioning and for scans that kept no keys.
- `docs/reference/known-limitations.md` (around `:31`): "SSH keys are not in the image" becomes true of Provisioning only.
- `process-docs/skills/real-host-validation-runs.md`: § 8 above.
- `process-docs/skills/instruction-line-values.md` § Out of Scope: `authorized_keys` content is no longer verbatim; it is built onto a tmpfiles line and proved (§ 3).
- `CHANGELOG.md`, `## [Unreleased]`, Changed: "With Local user delivery set to Image, SSH keys kept with `--preserve ssh-keys` go into the image: each user's `authorized_keys` is created on the first boot." The refine view field rename is internal to the binary and gets no entry.
- **Schema.** No snapshot schema change: `ssh_keys`, `ssh_key_count`, `preserved_ssh_keys` and `local_user_delivery` already hold everything this needs. The refine view and API change (`credentials_in_image`, `image_users_without_login`); inspectah has no compatibility promise before 1.0, so the old field is removed outright.

## 10. Open questions for Mark

1. § 4: always stage `inspectah-users.conf` and `COPY` it (recommended), or stage it only when there are keys?
2. § 5: replace `preserved_hash_in_image` with the two-flag `CredentialsInImage` (recommended), or keep the bool and add a separate `kept_keys_in_image` bool feeding the same alert?

## 11. Cut

- **Users whose home the image does not create** (home `/`, or a home elsewhere under `/var`): no keys in the image, listed in the keys comment. Placing their keys elsewhere would need a second mechanism for a case a test machine rarely has.
- **Fleet key merging.** The merged user's keys are written as they are; the fleet's first-host-wins user merge is an existing, separate item.
- **Refresh, rotation, removal.** Not designed (Mark Russell, 2026-12-18). `f` never rewrites an existing file.
- **Parsing key options.** Options pass through untouched; only control characters are refused.
- **The blueprint's one-key limit.** Unchanged.

## 12. Strongest case against

Option C, the sshd drop-in, reads keys from image content on every boot, so it needs no tmpfiles escaping, no per-release argument parsing, and no first-boot timing; the keys would also track the image, which a tester rebuilding often might quietly prefer. And A has the most **recalled** claims of the three: if RHEL 9's systemd-tmpfiles does not unescape `\n` in an `f` argument, or a label or StrictModes check fails on `/var/home`, A needs a fallback: a staged `authorized_keys` file per user under `/usr/share/inspectah/` and a tmpfiles `C` line that copies it into the home on first boot, which is more output than A.

What would change the recommendation: the build test showing RHEL 9's tmpfiles writes the `\n` literally or mangles `%` or quotes; a first-boot login failing on label or StrictModes on either release; or a decision that testers want keys to follow image updates, which would favour C.
