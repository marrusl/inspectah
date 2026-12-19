# Image Delivery Puts Kept SSH Keys Into the Image

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-18 |
| Status | Implemented on inspectah main. No open question. |
| Scope | Under Image delivery, each SSH key a scan kept with `--preserve ssh-keys` reaches the user's `authorized_keys` on the first boot of a machine built from the image, and the image is the only source of those keys. The tmpfiles file that carries the keys, the Containerfile lines and comments, the kickstart and blueprint lines for those users, the audit, HTML report, ownership notice and refine notice, the refine view fields, tests, docs. |
| Out of scope | Provisioning delivery, which is unchanged. Key refresh, rotation or removal on later image updates. Keys for users whose home the image does not create. Root, which the collector never records (uids 1000 to 59999 only). |
| Decisions it implements | Image delivery puts kept SSH keys into the image (Mark Russell, 2026-12-18). Under Image delivery the image is the only source of SSH keys for every user whose keys go into it: the kickstart writes no `sshkey` line and the blueprint no `key =` line for that user (Mark Russell, 2026-12-18). The export always stages `inspectah-users.conf` when there are home rules to emit (Mark Russell, 2026-12-18). `preserved_hash_in_image` becomes `CredentialsInImage { hashes, keys }`, both derived from emitted plan entries (Mark Russell, 2026-12-18). |
| Changes | Reverses, for Image delivery only, the 2026-11-21 rule that `authorized_keys` is left to provisioning and SSH keys are never part of the image (`process-docs/specs/implemented/2026-11-21-users-block-home-and-groups.md`, Decision row and § 6 item 6; Mark Russell, 2026-11-21). |
| Verified | Code read at inspectah `3570de886` (2026-12-18). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. Claims about systemd-tmpfiles, sshd, SELinux and bootc are marked **recalled** where they were not checked; § 8 lists the checks that settle them. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Why

Image delivery is an exploration and test feature, not a production path: only test machines should be built this way. On a test machine, logging in with your key on the first boot of the built image is a convenience worth having, and today it is missing. The image creates the users, but their keys only reach `inspectah-users.ks` and `inspectah-users.toml`, so a tester who builds and boots the image without a kickstart cannot log in by key.

Keys changing, rotating or being refreshed on later image updates is not a concern for non-production machines (Mark Russell, 2026-12-18). This design does not handle refresh, rotation or removal, and adds no caveat about them beyond the existing "not for production" warning.

## 2. What the code does today

- **Collection.** Keys are kept only with `--preserve ssh-keys` (or `all`); `--no-redaction` alone keeps none (`crates/cli/src/commands/scan.rs:537`, `:693`). `collect_ssh_keys` (`crates/collect/src/inspectors/users.rs:656`) reads `<home>/.ssh/authorized_keys` for each recorded user and, when keeping, stores each non-blank, non-comment line, trimmed, in the user's `ssh_keys`; `ssh_key_count` is always set. The snapshot carries `preserved_ssh_keys` (`crates/core/src/snapshot.rs:94`).
- **Kickstart and blueprint, under either delivery.** Both render from `ProvisioningDelivery` and create every listed user. For each user, `render_kickstart` writes `user --name=<u>` with its uid, gid, shell, home, groups and any `--iscrypted --password=`, then one `sshkey --username=<u> "<key>"` line per kept key, refusing one that `double_quoted_word_refusal` rejects with a FIXME (`crates/pipeline/src/render/users.rs:1015-1029`). `render_blueprint_toml` writes a `[[customizations.user]]` table with name, uid, gid (or the osbuild workaround comment for a user the image has), home, shell, groups and any `password`, then the first key as `key = ` and a NOTE counting the rest (`users.rs:1166-1176`). The blueprint already builds a `ContainerfileUserPlan` with no uploads for its gid workaround (`users.rs:1076`).
- **The Containerfile users block** (`ContainerfileUserPlan`, `users.rs:1264`; `body`, `:1614`) writes, under Image delivery: the intro comments (`DELIVERY_COMMENT`, which already says Image delivery "is for testing, not recommended for production"), group and `useradd` lines, a `chpasswd -e` line under a `# WARNING: Embedding password hashes` comment (`chpasswd_lines`, `:1728`), the home tmpfiles lines written by `RUN printf ... > /usr/lib/tmpfiles.d/inspectah-users.conf` (`home_lines`, `:1766`; `USERS_TMPFILES_CONF`, `:1199`), and the keys comment (`keys_lines`, `:1814`): `KEYS_COMMENT` ("SSH keys are not part of this image ..."), `KEPT_KEYS_COMMENT` when any user's keys were kept, and one count line per user with keys.
- **Hash notice.** `ContainerfileUserPlan::writes_preserved_hash` (`users.rs:1603`) is the one source for: `preserved_hash_in_image(snap)` (`users.rs:1232`), which drives `PRESERVED_HASH_NOTICE` in the audit report (`audit.rs:1815`), the HTML report (`report.rs:1151`) and refine's view field `preserved_hash_in_image` (`crates/refine/src/projection/decisions.rs:96`, `crates/web/src/web_types.rs:858`), which `UsersGroupsSection.tsx` shows as an inline English alert; and `ImageUsers { preserved_hash }` in the ownership plan (`ownership.rs:1078`, `:1188`), which adds a row to the "Local Users in the Image" notice group (`ownership_notice.rs:1317`) and a clause to the plan's summary (`ownership.rs:1589`).
- **Precedent for a staged file.** The kernel arguments file is staged under `config/` and copied by path (`containerfile.rs:2615-2626`).

## 3. Mechanism

### Options

**A. tmpfiles lines in `inspectah-users.conf` (recommended).** Beside each user's existing home line, add the `.ssh` directory and an `f` line whose argument is the user's keys:

```
d /var/home/alice 0700 alice alice -
d /var/home/alice/.ssh 0700 alice alice -
f /var/home/alice/.ssh/authorized_keys 0600 alice alice - ssh-ed25519 AAAA... alice@host\nssh-rsa AAAA... alice@laptop\n
```

`f` writes its argument only when it creates the file; on an existing file it may still adjust owner and mode, but leaves the content alone (**recalled**, `tmpfiles.d(5)`). So the keys land on first boot, and a later edit by the user survives every boot after. The file is real content in the user's real home, with the ownership and modes sshd's StrictModes wants, and it behaves like a provisioned host's. It reuses the block's existing home mechanism and puts nothing under `/var` at build time.

**B. Write `authorized_keys` into `/var/home` in the Containerfile.** Rejected. This is what the 2026-11-21 spec removed: `/home` is a symlink to `var/home` and `/var/home` does not exist on the base (measured then), bootc unpacks image `/var` only at install, and `bootc container lint`'s `var-tmpfiles` check warns about `/var` content no tmpfiles line covers (**recalled**). It fails criterion 2 and contradicts "homes are made at boot."

**C. An sshd drop-in reading keys from `/usr` or `/etc`.** For example `AuthorizedKeysFile .ssh/authorized_keys /usr/share/inspectah/ssh/%u` in `/etc/ssh/sshd_config.d/`. Lint clean and works every boot, but it changes sshd's configuration for every user, and sshd takes the first value it reads for a keyword (measured for `PermitRootLogin`: `process-docs/skills/real-host-validation-runs.md`, "A drifted image refuses root ssh"), so a migrated drop-in that sorts earlier and sets `AuthorizedKeysFile` silently disables it. The keys are root-owned files the user cannot edit, unlike any provisioned host. More moving parts than A for no gain that matters here.

### Criteria, for A

1. **Works on first boot.** `systemd-tmpfiles-setup.service` runs before `sysinit.target`, so before sshd, unless a migrated unit override changes sshd's ordering (**recalled**). Within one invocation, a configured parent is created before its children, across every file that invocation reads (**recalled**); the home, `.ssh` and `f` lines stay in the one file so nothing depends on separate invocations. Users and groups already exist then: the block creates them at build time, groups first.
2. **Lint.** The image gains only a file under `/usr/lib/tmpfiles.d/`, as today. No new warning expected (**recalled**); § 8 compares warnings, not exit status.
3. **Readable Containerfile.** The block already writes this file. With key lines the content is long and multi-line, so the export stages the file and the Containerfile copies it (§ 4).
4. **Ownership, modes, SELinux.** tmpfiles sets owner and mode on each line. It labels what it creates from the policy, and the policy is expected to treat `/var/home` as `/home`, so `.ssh` gets `ssh_home_t` (**recalled**, unverified on either release's policy). sshd checks the canonical path of `authorized_keys`: each component from the file up to the canonical home `/var/home/alice` must be owned by root or the user and not writable by group or other, and the walk normally stops at the home (**recalled**). `0700`/`0700`/`0600` owned by the user meets that.

### Writing the argument

The argument is the rest of the line after the age field: spaces and quotes are kept, C escapes are unescaped, and `%` specifiers expand, on systemd 252 as on 257 (**recalled**). `f` writes the result as it is and adds no newline (**recalled**). Each key is therefore built, not copied verbatim:

- refused, with a FIXME (§ 4), when it is empty or `has_line_break_or_control` (`crates/core/src/types/destination.rs:25`) holds for it: every control character, tab included, and every line terminator in `LINE_TERMINATORS`, so C1 controls and U+2028 and U+2029 too. This is the guard every other line-structured value the export writes uses, and it is the image's half of the kickstart's own refusal, so a key the image refuses is one the kickstart would refuse as well;
- `\` becomes `\\`, `%` becomes `%%`;
- each accepted key is followed by `\n`, so the file is one key per line and its final byte is a newline. OpenSSH reads a last key line that ends at end of file without one (**recalled**), but a user who appends with `echo ... >> authorized_keys` would join their key onto the last line.

Quotes, spaces and key options (`from="..."`, `command="..."`) pass through as written. The `f` line is written only for a user with at least one accepted key and a home rule of `Tmpfiles`.

Type sketch, in the style of the plan's other proved fields:

```rust
/// One kept key, proved to fit a tmpfiles argument: not empty, no line
/// break or control character, `\` and `%` escaped.
struct TmpfilesKey(String);

enum PlannedKey {
    Line(TmpfilesKey),
    /// No line: a FIXME naming why and the key, sanitized for a comment
    /// while planning.
    Refused { reason: &'static str, shown_key: String },
}

// PlannedUser: `keys_kept: bool` becomes
keys: Vec<PlannedKey>,

impl ContainerfileUserPlan {
    /// Whether the image writes `name`'s `authorized_keys`: an accepted
    /// user with a `Tmpfiles` home rule and at least one `PlannedKey::Line`.
    /// The one source for the `f` line, the kickstart and blueprint, the
    /// notices and the no-login view field.
    pub(crate) fn keys_in_image(&self, name: &str) -> bool;
}
```

This moves the `authorized_keys` content out of `process-docs/skills/instruction-line-values.md` § Out of Scope ("verbatim snapshot file contents are copied, not built"): it now goes on a line-structured file, so a line break in a snapshot's key would add a tmpfiles directive. The refusal above is that rule's proof.

## 4. The Containerfile under Image delivery

The export always stages `config/usr/lib/tmpfiles.d/inspectah-users.conf` when the block has home rules to emit, with the home lines and any key lines, and the block writes `COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/` where the `printf` is today. One code path, as the kernel arguments file does; a scan without keys changes from `printf` to `COPY` too.

The block reads:

```
# Home directories are created at boot by systemd-tmpfiles, not in the image.
# tmpfiles resets their owner and mode on every boot; to change that on one
# host, put a file named inspectah-users.conf in /etc/tmpfiles.d/.
# The first boot also writes each user's authorized_keys with the SSH keys
# this scan kept.
COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/
```

The last two comment lines appear only when the file has an `f` line.

**The keys comment** lists only users with keys on the host whose keys the image does not write (redacted scan, home not created, or every key refused):

```
# These users' SSH keys are not in this image. Provision them at install time
# with kickstart (sshkey --username=<user>), cloud-init, or a systemd credential.
# bob had 2 keys in /home/bob/.ssh/authorized_keys on the host.
```

When the scan kept no keys (`preserved_ssh_keys` false), one more line follows the first two: `# Scan with --preserve ssh-keys to put them in the image.` `KEYS_COMMENT` is rewritten to the two lines above and `KEPT_KEYS_COMMENT` goes away.

**A refused key** adds `# FIXME: SSH key for user <u> not written: the key <reason>: <shown_key>` after the keys comment, for every user, whether or not the user's other keys are in the image. Nothing else carries that key (§ 6).

No new WARNING comment. `DELIVERY_COMMENT` already says the image is for testing, which is the only caveat this change carries. The `chpasswd` WARNING is unchanged.

Fleet: the keys follow the home lines wherever the block writes them (after the packages when the accounts phase runs first). No other fleet handling.

## 5. Notices in the audit, HTML report, ownership notice and refine

Replace `preserved_hash_in_image(snap) -> bool` with:

```rust
/// What the Image-delivery users block writes into the image that a scan
/// kept with Preserve. Derived from emitted plan entries; the one source
/// for every notice below.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialsInImage {
    /// A preserved crypt hash goes on the `chpasswd` line. A password set
    /// in refine does not set this.
    pub hashes: bool,
    /// Some user's `keys_in_image` holds: a kept key goes on an `f` line.
    pub keys: bool,
}

pub fn credentials_in_image(snap: &InspectionSnapshot) -> CredentialsInImage;
```

`hashes` is today's `writes_preserved_hash`. Each flag drives its own sentence, so the three states (`hashes`, `keys`, both) are the two sentences alone or together, the hash one first.

- **Audit and HTML report.** `PRESERVED_HASH_NOTICE` when `hashes`, as today. A new `KEPT_KEYS_NOTICE` when `keys`: "Local user delivery is set to Image, so the image contains SSH keys kept by this scan: their holders can log in to every machine built from it. Build only test machines from this image." It names the keys the image holds, not every key the scan kept.
- **Ownership notice.** `ImageUsers { preserved_hash: bool }` becomes `ImageUsers { credentials: CredentialsInImage, users_with_keys: usize }`, where `users_with_keys` counts the users for whom `keys_in_image` holds and is nonzero exactly when `credentials.keys` is set. "Local Users in the Image" in the audit and HTML report gains the row "The image contains SSH keys kept by this scan: their holders can log in to every machine built from it." when `keys`. The row says the image holds kept keys, not that every kept key is in it, so it stays true when some users' keys are not. The summary clauses (`notice_clauses`, which feed the export notice and the Containerfile counts line) gain nothing; the fact reaches the export warnings as its own keyed entry, below.
- **Export warnings.** The shared summary is English: `OwnershipPlan::export_notice()` (`crates/pipeline/src/render/ownership.rs:1358`) builds it with `format!`, `render_refine_export` (`crates/refine/src/session.rs:6013`) adds it to refine's warnings, and the tarball route (`crates/web/src/handlers.rs:544`) sends it in `x-export-warnings`. The new fact therefore does not go into that text. It is a separate entry carrying a catalog key and typed fields:

  ```rust
  /// An export warning whose sentence is in the catalog: `key` picks the
  /// entry, the fields fill it. Serialized flat beside `kind`.
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(tag = "key")]
  pub enum ExportMessage {
      /// The image holds kept SSH keys for `users` local users.
      #[serde(rename = "image_holds_kept_ssh_keys")]
      ImageHoldsKeptSshKeys { users: usize },
  }

  // ExportWarning: `text: String` becomes one of
  enum WarningBody {
      Text { text: String },
      Message(ExportMessage),
  }
  // built through a third constructor, ExportWarning::notice_message(ExportMessage).
  ```

  The header entry is `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}`, with no `text`. `ownership_notice::export_warnings` returns it after the counts and the after-deployment notice, when `credentials.keys` is set; `inspectah scan` prints it after the counts line as `Notice: ` and the catalog sentence (`inspectah_core::catalog::sentence`). The client's `parseExportWarnings` (`crates/web/ui/src/api/exportWarnings.ts`) accepts an entry with a `key` the catalog knows and shows `catalogSentence` for it; an entry with an unknown key, or with neither `key` nor `text`, stays unreadable as today. The count is the only field, so no host text reaches the header. The existing English entries are not converted here.
- **Refine.** The view field `preserved_hash_in_image: bool` becomes `credentials_in_image: CredentialsInImage`. The alert's text moves out of `UsersGroupsSection.tsx` into the catalog as two keys, each with a `label` and a plain `sentence`: `preserved_hashes_in_image` and `kept_ssh_keys_in_image`. The alert shows the sentence for each flag that is set. No prose in the API.

**Catalog contract.** The new keys, `preserved_hashes_in_image`, `kept_ssh_keys_in_image`, `image_user_without_login` (§ 7) and `image_holds_kept_ssh_keys`, go into `crates/core/src/catalog/en.json`, and the file is copied byte for byte over `crates/web/ui/src/catalog/en.json` (`ui_catalog_equals_core_catalog`, `crates/core/src/catalog/tests.rs:1380`). They have no core wire type (the first three are UI keys, the fourth is `ExportMessage` in the pipeline crate), so they join `KEYS_OUTSIDE_CORE` (`tests.rs:53`), which `catalog_keys_equal_wire_names` (`:1117`) checks against the catalog; `image_user_without_login` gets its `name` field example in `OUTSIDE_CORE_FIELDS`, and `image_holds_kept_ssh_keys` its `users` example. A pipeline test holds `ExportMessage`'s serialized `key` equal to the catalog key, as the kernel argument refusals' tests do. `image_holds_kept_ssh_keys` reads "The image contains SSH keys kept by this scan for {users} of its local users: their holders can log in to every machine built from it. Build only test machines from this image."; a plain sentence, so no `plural_on`. Each key gets a case in `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json` (`catalog_render_fixture`, `:1292`). No key has `variants`, so the per-variant example check (`:1202`) has nothing new to cover; two plain keys were chosen over one key with a `{what}` variant because `OUTSIDE_CORE_FIELDS` holds one example per key and could not show all three variants without changing the harness.

## 6. Kickstart and blueprint under Image delivery

The image is the only source of keys for a user whose `keys_in_image` holds. This removes the second writer: an installer-created `authorized_keys` would make the image's create-only `f` line write nothing, and both provisioning files deliver fewer keys than the image does (the kickstart refuses a key with a double quote, so most option-prefixed keys; the blueprint carries only the first key).

`render_kickstart` and `render_blueprint_toml` build the plan with no uploads, as the blueprint already does, and for each user:

| User | Kickstart | Blueprint |
|---|---|---|
| `keys_in_image` holds | `user` line unchanged; no `sshkey` lines; one comment `# SSH keys for user <u> are in the image.` | table unchanged; no `key =` or NOTE line; one comment `# SSH keys for <u> are in the image.` |
| Any other user, or Provisioning delivery | unchanged | unchanged |

Everything else both files write for image users stays: the `user` options and password, the groups, the gid workaround, the `%post` group administrators.

**A user whose keys cannot all go into the image.**

- Some keys accepted, some refused: `keys_in_image` holds, so neither provisioning file carries any key for that user. The refused key is in no artifact and its FIXME says so. The kickstart would have refused it too; the blueprint could have carried it only as the user's first key.
- Every key refused, or a home the image does not create: `keys_in_image` does not hold, the image writes no `f` line, and the kickstart and blueprint write what they write today. Each file is then the only writer.

No second writer is needed for either case.

## 7. The "user cannot log in" view field

A 2026-12-17 UX consult proposed an inline warning under the Image choice when a user the image creates has no password, backed by a view field derived from `ContainerfileUserPlan`. With keys in the image the condition becomes "no password and no key in the image."

```rust
/// Users the Image-delivery block creates that get neither a password on
/// the `chpasswd` line nor an `authorized_keys` line, in plan order.
/// Empty under Provisioning.
pub image_users_without_login: Vec<String>,
```

Derived by `ContainerfileUserPlan::users_without_login()`: accepted users whose `password` is `None` or `NotCrypt` and for whom `keys_in_image` does not hold. A password set in refine counts as a password (`chosen_hash` includes it), so a new password plus kept keys gives `CredentialsInImage { hashes: false, keys: true }` and no warning. A pub fn `image_users_without_login(snap)` in `render/users.rs` feeds the view. The UI shows one catalog sentence per user, key `image_user_without_login`, field `name`; account names are data, not prose.

Wording assumptions in the consult that change:

- The proposed body sentence "SSH keys never go into the image, only into the kickstart" is now false. The fix it offers becomes: set a password, or rescan with `--preserve password-hashes,ssh-keys`.
- The title becomes "no password or SSH key" rather than "no password".
- Its state row "Keys kept, hashes not: same as redacted" no longer holds: a user whose kept keys are written draws no alert.
- Its strongest-case paragraph named exactly this change as what would move the condition; it has happened.

A related 2026-12-17 docs and strategy consult changes too: its fact 2 ("SSH keys never enter the image, preserved or not") and its suggested UI intent sentence ("SSH keys are never in the image") are now wrong for Image delivery; its "the real gap is keys" closes for an image-only test with `--preserve ssh-keys`; its how-to option B now gives key login in the test image, and its advice to point testers at kickstart, bootc-image-builder or cloud-init for keys applies to Provisioning only.

## 8. Tests and checks

**Unit and snapshot (`crates/pipeline/src/render/users.rs`, `crates/pipeline/tests/users_render_test.rs`).**

- The tmpfiles file: `.ssh` `d` line and `f` line per user with an accepted key; several keys each followed by `\n`; `\` and `%` escaped; a user whose home rule is `Exists` or `NotCreated` gets no key lines and appears in the keys comment.
- Refusal, table-driven: empty, NUL, tab, CR, LF, U+0085, U+009B, U+2028 and U+2029 each refused with the FIXME and no line for that key.
- One accepted and one refused key for one user: the accepted key is on the `f` line, the refused key's FIXME shows its sanitized text, and the kickstart and blueprint carry neither.
- Mixed users: alice with one accepted and one refused key, bob with kept keys and a home the image does not create. The audit notice is `KEPT_KEYS_NOTICE`; the ownership notice has the row "The image contains SSH keys kept by this scan" and `users_with_keys` is 1; the keys comment lists bob and not alice; alice's FIXME is there; the kickstart has bob's `sshkey` lines and alice's "in the image" comment and no `sshkey` for her.
- The Containerfile: the `COPY` line replaces the `printf` on every scan with home rules; the two extra home comment lines only with an `f` line; the rewritten keys comment and the `--preserve ssh-keys` line only when `preserved_ssh_keys` is false. Update the existing tests that assert `KEPT_KEYS_COMMENT` (`users.rs` around `:2211`) and the `printf` tmpfiles line (around `:2240`), and the kickstart and blueprint tests (around `:2072-2175`).
- `credentials_in_image` replaces the three `preserved_hash_in_image` table tests (`users_render_test.rs` around `:941`, `:1063`, `:1139`): none, hashes, keys, both, a refine-set password with kept keys (`{ false, true }`), and every key refused (`keys` false).
- `image_users_without_login`: no password and no keys; keys only; password only; refine-set password; every key refused; Provisioning gives empty.
- Ownership notice: the keys row with `keys`, and not without; `notice_clauses` is the same with and without `keys`. `export_warnings` ends with the `image_holds_kept_ssh_keys` entry, `users` counting the users whose `keys_in_image` holds, only with `keys`.
- Insta snapshots of an Image-delivery Containerfile, kickstart and blueprint change; review the diff.

**Catalog.** The § 5 contract: both catalog files, `KEYS_OUTSIDE_CORE`, `OUTSIDE_CORE_FIELDS`, and the render fixture cases.

**Header contract.** A `crates/web/tests/api_test.rs` test exports an Image-delivery session whose snapshot kept keys for one user, parses `x-export-warnings`, and asserts the entry `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":1}` exactly, with no `text`, and that no entry's `text` mentions SSH keys; the same export under Provisioning carries no such entry. A `handlers.rs` unit test round-trips a keyed entry through `warnings_header_value` and its size cap. A vitest case in `exportWarnings` parses a keyed entry to its catalog sentence and an unknown key to the unreadable failure.

**Refine and web.** `crates/refine/tests/users_integration_test.rs` (around `:390`), `crates/web/tests/api_test.rs` (around `:6994`), the adapter and `web_types` field rename, the e2e JSON fixtures that carry `preserved_hash_in_image` (about two dozen under `crates/web/ui/e2e/fixtures/`), `emptyView.ts`, and vitest for the alert with neither flag, hashes, keys, and both.

**`users_build_test.rs` (ignored, podman).** The harness builds from the render directory, so the staged file is in the build context. Two new cases, each on both bases:

- **Create.** A `spec_host()` user with two keys: one with `%` in its comment, one with an option holding quotes and the literal characters `\n`, such as `command="echo a\nb"`. After the build, run `systemd-tmpfiles --create` both with `inspectah-users.conf` named and with no file named, then `stat -c '%a %U %G'` for `.ssh` and `authorized_keys`, and compare the file's bytes with the expected bytes: the two keys exactly as kept, each followed by one newline, the literal backslash and `n` kept as two characters, the final byte a newline. This runs the target release's own systemd-tmpfiles, so it settles § 3's argument and final-byte claims for that release.
- **Existing file.** Seed `/var/home/<u>/.ssh/authorized_keys` with other bytes, as an installer or a user edit would, run `systemd-tmpfiles --create`, and confirm the bytes are unchanged.

The lint step's output is compared with a keyless build of the same base by warning name and path, not by exit status.

**Real-host check** (`process-docs/skills/real-host-validation-runs.md`, the preserved-scan step around lines 106-125), on RHEL 9 and RHEL 10. Before the scan, generate a key pair on the Mac and add its public key to `appuser`'s `authorized_keys` beside driftify's planted line, plus a second generated public key with the `command="echo a\nb"` option and a `%` in its comment. "Keys do not go into the image" turns around: the users block has the `COPY` of `inspectah-users.conf` and no "not in this image" comment for `appuser`; the staged file has an `f` line with both keys; `inspectah-users.ks` and `inspectah-users.toml` have the "in the image" comment for `appuser` and no `sshkey` or `key =` line.

Install by two routes, each booted:

- `bootc install to-existing-root`, the route the skill already boots. The new deployment's `/var` starts empty, so nothing but the image supplies `appuser`'s keys (**recalled**; the check below confirms it).
- A bootc-image-builder disk built with `inspectah-users.toml`, booted. With no `key =` for `appuser`, the expected result is the same as the first route: tmpfiles writes both keys. The disk is attached to `rhel9` and `rhel10`, as a second disk on those guests or as a new VM, and booted; that attachment is the one VM configuration change this check makes beyond start, stop and revert (Mark Russell, 2026-12-18). Each guest is reverted afterward.

On first boot of each:

1. `ssh -o IdentitiesOnly=yes -o IdentityAgent=none -o PreferredAuthentications=publickey -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -i <generated key> appuser@<vm>` logs in. `appuser` has no password. If it fails, read `sshd -T` (`usepam`, `authorizedkeysfile`) and `chage -l appuser` before changing the design: `UsePAM no` or account expiry can refuse a passwordless user's key (**recalled**).
2. `systemctl show -p After sshd.service` and the boot journal show sshd starting after `systemd-tmpfiles-setup.service` finished.
3. `stat -c '%a %U %G'` on `/var/home/appuser`, `.ssh` and `authorized_keys` gives `700`, `700`, `600`, owner `appuser`; `cmp` of `authorized_keys` with the expected bytes passes.
4. Before any relabel: `matchpathcon /home/appuser/.ssh /var/home/appuser/.ssh` and `ls -Zd /var/home/appuser/.ssh /var/home/appuser/.ssh/authorized_keys` show `ssh_home_t`.

**Claims the checks settle.** `f` writes content only on create and adds no newline; the argument is read to end of line with C escapes and `%` specifiers (both by the build test, per release). Parents before children within one invocation (build test, both invocations). tmpfiles setup before sshd, the `ssh_home_t` label on both path spellings, StrictModes on the canonical path, and key-only login for a passwordless user (booted routes). No new lint warning (build test's warning comparison).

## 9. Docs, skills, CHANGELOG, schema

- `docs/how-to/review-and-refine.md` (around `:611-618`): under Image, kept keys are in the image and written to `authorized_keys` on first boot, and the kickstart and blueprint carry none for those users; the "provision them at install time" advice stays for Provisioning and for keys the image does not hold.
- `docs/reference/known-limitations.md` (around `:31`): "SSH keys are not in the image" becomes true of Provisioning only; the blueprint's one-key limit no longer applies to image users.
- `process-docs/skills/real-host-validation-runs.md`: § 8 above, including the image-builder disk route and its one allowed attachment.
- `process-docs/skills/refine-export-warnings-header.md`: the contract gains the keyed entry (`kind`, `key` and typed fields, no `text`), and the ownership producer's entry list gains `image_holds_kept_ssh_keys`.
- `process-docs/skills/instruction-line-values.md` § Out of Scope: `authorized_keys` content is no longer verbatim; it is built onto a tmpfiles line and proved (§ 3).
- `CHANGELOG.md`, `## [Unreleased]`, Changed: "With Local user delivery set to Image, SSH keys kept with `--preserve ssh-keys` go into the image: each user's `authorized_keys` is created on the first boot, and `inspectah-users.ks` and `inspectah-users.toml` no longer carry those keys." The refine view field rename is internal to the binary and gets no entry.
- **Schema.** No snapshot schema change: `ssh_keys`, `ssh_key_count`, `preserved_ssh_keys` and `local_user_delivery` already hold everything this needs. The refine view and API change (`credentials_in_image`, `image_users_without_login`); inspectah has no compatibility promise before 1.0, so the old field is removed outright.

## 10. Cut

- **Users whose home the image does not create** (home `/`, or a home elsewhere under `/var`): no keys in the image, listed in the keys comment, and the kickstart and blueprint keep their keys. Placing their keys elsewhere would need a second mechanism for a case a test machine rarely has.
- **Keys holding a tab or other control character.** Refused, though sshd accepts a tab between fields. Normalizing them would add a rewrite rule for a key line no common tool writes.
- **A local user a package installed from an upload creates, with kept keys.** The kickstart and blueprint read the plan with no uploads, so they see such a user as one the block creates and drop its keys while the image, which knows the package creates it, writes none. A package-created user in the 1000 to 59999 range with an `authorized_keys` is not a realistic test machine.
- **Fleet key merging.** The merged user's keys are written as they are; the fleet's first-host-wins user merge is an existing, separate item.
- **Refresh, rotation, removal.** Not designed (Mark Russell, 2026-12-18). `f` never rewrites an existing file's content.
- **Parsing key options.** Options pass through untouched; only the guard above refuses anything.
- **A key a tester adds to the kickstart by hand.** An `sshkey` line put back into `inspectah-users.ks` for an image user makes the installer write `authorized_keys` first, and the image's keys are then not written. The kickstart's comment for that user says where the keys come from; nothing else guards it.

## 11. Strongest case against

Option C, the sshd drop-in, reads keys from image content on every boot, so it needs no tmpfiles escaping, no per-release argument parsing, and no first-boot timing; the keys would also track the image, which a tester rebuilding often might quietly prefer. And A has the most **recalled** claims of the three: if RHEL 9's systemd-tmpfiles does not unescape `\n` in an `f` argument, or a label or StrictModes check fails on `/var/home`, A needs a fallback: a staged `authorized_keys` file per user under `/usr/share/inspectah/` and a tmpfiles `C` line that copies it into the home on first boot, which is more output than A.

Making the image the only source has its own cost. A tester who installs with the kickstart or blueprint now gets keys only if the first boot runs tmpfiles as expected; before, the installer wrote them even when that failed. And a key the image refuses is now in no artifact, where the blueprint might have carried it as the user's first key.

What would change the recommendation: the build test showing RHEL 9's tmpfiles writes the `\n` literally or mangles `%` or quotes; a first-boot login failing on label, StrictModes or ordering on either release; or a decision that testers want keys to follow image updates, which would favour C.
