# Image Delivery SSH Keys Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** under Image delivery, each SSH key a scan kept with `--preserve ssh-keys` reaches the user's `authorized_keys` on the first boot of a machine built from the image, through tmpfiles lines in a staged `inspectah-users.conf`, and the image is the only source of those keys.

**Spec:** `process-docs/specs/implemented/2026-12-18-image-delivery-ssh-keys.md` at `70d294902`. This plan cites it as "§ N" and does not restate it: read the section a task names before starting the task. Where the spec does not settle something a task needs, the task carries the choice and [Implementation choices](#implementation-choices) lists it; do not decide anything else in code.

**Architecture:** § 3 option A. `ContainerfileUserPlan` gains each user's planned keys and the one predicate `keys_in_image`; the staged tmpfiles file, the Containerfile comments, the kickstart and blueprint, `CredentialsInImage`, the ownership notice, the keyed export warning and the refine view fields all read that plan. Line numbers in the spec were read at `3570de886`; the symbol name is the identifier.

**Tech Stack:** Rust (`serde`, `insta`), the React UI under `crates/web/ui` (Vitest, PatternFly 6), podman and the RHEL `rhel-bootc` bases for the ignored build test, the RHEL 9 and RHEL 10 test guests for the booted check.

**Lane key.** Each task is marked **[Rust]**, **[Rust + Frontend]** (one commit must touch both, because the pre-commit hook runs the cargo gates and Vitest on the same commit), **[Web frontend]**, **[Docs]** or **[Real host]**.

## Global Constraints

- **No compatibility code** (Mark Russell, 2026-11-20). The view field `preserved_hash_in_image` is removed outright, not aliased. No migration notes, upgrade code, shims or load hints. No snapshot schema change (§ 9).
- **Wire keys, not prose.** Every new readable text that crosses the API is a catalog key with typed fields: edit `crates/core/src/catalog/en.json`, copy it byte for byte over `crates/web/ui/src/catalog/en.json`, and follow `process-docs/skills/catalog.md`. The existing English export warnings are not converted (§ 5).
- **One predicate.** `ContainerfileUserPlan::keys_in_image(name)` is the only source for the `f` line, the kickstart and blueprint, `CredentialsInImage::keys`, `users_with_keys`, the keyed export warning and `image_users_without_login` (§ 3).
- **The refusal guard is `has_line_break_or_control`** (`crates/core/src/types/destination.rs`), plus empty (§ 3, Writing the argument). Do not write a narrower check.
- **RHEL 10 ships dnf 4, not dnf5.** Any command or note in a task that names dnf on RHEL 10 says dnf 4.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with crate-scoped tests: `cargo test -p <crate> --lib <filter>` or `cargo test -p <crate> --test integration <filter>`. Frontend: from `crates/web/ui`, `npx vitest run <path>`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs them, and Vitest when a commit touches `crates/web/ui/`, and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Private plan, public tests.** `ContainerfileUserPlan` and its methods (`tmpfiles_conf`, `keys_in_image`, `users_with_keys_in_image`, `users_without_login`) are `pub(crate)` and stay so. Direct plan assertions live in the `users.rs` unit tests; integration tests under `crates/pipeline/tests/` assert literal staged bytes and public output (`render::render_all`, `write_users_tmpfiles`, `render_containerfile_users`, `render_kickstart`, `render_blueprint_toml`, `credentials_in_image`, `image_users_without_login`, `OwnershipPlan::from_snapshot`).
- **Fixtures.** The e2e JSON fixtures under `crates/web/ui/e2e/fixtures/` that carry `preserved_hash_in_image` (38 files at `70d294902`) are re-recorded where a recorder exists (`UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration e2e_fixtures_test::`) and edited otherwise, per `process-docs/skills/e2e-fixtures-are-hand-maintained.md`. Read every re-recorded diff: a change outside the two view fields is a regression until explained.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person, team or reviewer names in commits, comments or docs.
- **Rendered, catalog and doc text** follows the voice rules: no em dashes, not "shape", not "immutable".

## Review Focus

1. **A key whose bytes change on the way to `authorized_keys`.** A `%` in a comment, a `\` in an option, quotes and spaces must reach the file as kept. Task 2 `tmpfiles_key_escapes_backslash_and_percent` pins the line; Task 9's `keys_create` pins the bytes per release.
2. **A key line that adds a tmpfiles directive.** Any line terminator or control character in a snapshot key, including C1, U+2028 and U+2029, must refuse that key with a FIXME and write nothing. Task 2 `tmpfiles_key_refusals` and `refused_keys_render_fixme`.
3. **Two writers of one `authorized_keys`.** A user whose keys go into the image must have no `sshkey` and no `key =` line, and a user whose keys do not must keep them. Task 3 `kickstart_and_blueprint_follow_keys_in_image`.
4. **A notice that claims keys the image does not hold, or misses keys it does.** Every notice, the keyed header entry and the no-login warning read `keys_in_image`; the mixed-users case pins all of them together. Tasks 3, 4 and 6 each assert their part of `mixed_users`.
5. **A header entry the client cannot read.** A keyed entry with no `text` must render its catalog sentence, and an unknown key must still surface as the unreadable failure. Task 5 header contract test and Task 8 `parses_keyed_entries`.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pipeline/src/render/users.rs` | `TmpfilesKey`, `PlannedKey`, `PlannedUser::keys`, `keys_in_image`, `users_with_keys_in_image`, `users_without_login`, `tmpfiles_conf`, `write_users_tmpfiles`, the `COPY` and comments, `KEYS_COMMENT` rewritten, `KEPT_KEYS_COMMENT` gone, the kickstart and blueprint rows, `CredentialsInImage`, `credentials_in_image`, `image_users_without_login`, `KEPT_KEYS_NOTICE` (Tasks 1 to 4, 6) |
| `crates/pipeline/src/render/mod.rs`, `crates/refine/src/session.rs` | Stage `config/usr/lib/tmpfiles.d/inspectah-users.conf` beside the sysusers files (Task 1) |
| `crates/pipeline/src/render/audit.rs`, `crates/pipeline/src/render/report.rs` | `PRESERVED_HASH_NOTICE` and `KEPT_KEYS_NOTICE` from `CredentialsInImage` (Task 4) |
| `crates/pipeline/src/render/ownership.rs`, `crates/pipeline/src/render/ownership_notice.rs` | `ImageUsers { credentials, users_with_keys }`, the keys row, the keyed entry in `export_warnings` (Tasks 4, 5) |
| `crates/pipeline/src/export_warning.rs` | `ExportMessage`, the keyed body, `notice_message` (Task 5) |
| `crates/cli/src/commands/scan.rs` | Print the keyed notice after the counts line (Task 5) |
| `crates/core/src/catalog/en.json`, `crates/web/ui/src/catalog/en.json`, `crates/core/src/catalog/tests.rs`, `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json` | The four catalog keys (Task 5 for `image_holds_kept_ssh_keys`, Task 6 for the three UI keys) |
| `crates/refine/src/projection/{decisions.rs,types.rs}`, `crates/web/src/{web_types.rs,adapter.rs}`, `crates/web/ui/src/api/types.ts`, `crates/web/ui/src/test-utils/emptyView.ts` | `credentials_in_image`, `image_users_without_login` (Task 6) |
| `crates/web/ui/src/components/UsersGroupsSection.tsx` | The credentials alert from catalog keys, the no-login warning (Task 7) |
| `crates/web/ui/src/api/exportWarnings.ts` | Keyed header entries (Task 8) |
| `crates/pipeline/tests/users_build_test.rs` | The two ignored key cases and the lint comparison (Task 9) |
| `docs/`, `process-docs/skills/`, `CHANGELOG.md` | § 9 (Task 10) |

---

### Task 1: Always stage `inspectah-users.conf` and `COPY` it [Rust]

Spec: § 4 (first paragraph, the block's home comment lines), § 8 (the Containerfile bullet, the `COPY` part).

**Files:**
- Modify: `crates/pipeline/src/render/users.rs` (`ContainerfileUserPlan::tmpfiles_conf(&self) -> Option<String>`: the `d` lines `home_lines` writes today, one per line, ending in a newline; `None` when there are no home rules to emit. `home_lines` writes the home comment and `COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/` where the `printf` is today. `pub fn write_users_tmpfiles(snap: &InspectionSnapshot, uploads: &VerifiedUploads, out: &Path) -> std::io::Result<()>` writes `tmpfiles_conf()` to `out/config/usr/lib/tmpfiles.d/inspectah-users.conf` when it is `Some`, with the plan built from the same snapshot and uploads the Containerfile uses)
- Modify: `crates/pipeline/src/render/mod.rs` (call it beside `sysusers::write_sysusers_files`, with `&no_uploads`), `crates/refine/src/session.rs` (call it beside `write_sysusers_files` at about `:5951`, with `&verified`)
- Test: `crates/pipeline/src/render/users.rs` unit tests: the `printf` assertion near `:2240` becomes the `COPY` line; the test near `:2205` that forbids `COPY` ("Keys are provisioned, not copied") allows exactly the `inspectah-users.conf` `COPY` and still forbids `install -d`. `crates/pipeline/tests/users_render_test.rs`: `u4_nothing_under_home_or_var_at_build_time` (near `:365`) allows exactly that `COPY` line, and no other active line names `/var`; the U5 test (near `:414-460`) reads its `d` lines from the staged file instead of the `printf` argument, and its assertion near `:452` that `config/usr/lib/tmpfiles.d` does not exist becomes: that directory holds only `inspectah-users.conf`. Re-record the Image-delivery Containerfile `insta` snapshots (`cargo insta review`; only the users block's tmpfiles lines may change)

- [ ] **Step 1: Failing tests.**
  - `tmpfiles_conf_holds_the_home_lines` (unit, `users.rs`): an Image-delivery plan with two `Tmpfiles` homes gives exactly their two `d` lines, newline-terminated; a plan with no home rules gives `None`; Provisioning gives `None`.
  - `users_block_copies_the_staged_tmpfiles_file` (`users_render_test.rs`): the block has the `COPY` line, no `printf ... > /usr/lib/tmpfiles.d/inspectah-users.conf`, and the first three home comment lines of § 4; a scan without keys has neither of the two key comment lines.
  - `export_stages_users_tmpfiles` (`users_render_test.rs`): `inspectah_pipeline::render::render_all` of a `spec_host()` snapshot with `alice` into a temp dir writes `config/usr/lib/tmpfiles.d/inspectah-users.conf` whose content is exactly the line `d /var/home/alice 0700 alice appgrp -` and a newline, and writes no such file under Provisioning.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib render::users` and `cargo test -p inspectah-pipeline --test integration users_render_test::`. Expected: compile errors.
- [ ] **Step 3: Implement.** `USERS_TMPFILES_CONF` stays the destination; add the staged source path as a named constant beside it.
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-refine --test integration users_integration_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): stage the users tmpfiles file and copy it into the image`.

### Task 2: Planned keys, the `f` line and the keys comments [Rust]

Spec: § 3 (Writing the argument, the type sketch), § 4 (the two key comment lines, the keys comment, the refused-key FIXME), § 8 (the tmpfiles, refusal and Containerfile bullets).

**Files:**
- Modify: `crates/pipeline/src/render/users.rs`:
  - `struct TmpfilesKey(String)`, built only by `TmpfilesKey::new(key: &str) -> Result<TmpfilesKey, &'static str>`: `Err` with the reason when the key is empty or `has_line_break_or_control` holds; otherwise `\` becomes `\\` and `%` becomes `%%`.
  - `enum PlannedKey { Line(TmpfilesKey), Refused { reason: &'static str, shown_key: String } }`, `shown_key` sanitized for a comment as the block's other FIXMEs sanitize host text.
  - `PlannedUser.keys_kept: bool` becomes `keys: Vec<PlannedKey>`, one per kept key, in snapshot order.
  - `pub(crate) fn keys_in_image(&self, name: &str) -> bool`: an accepted user with home rule `Tmpfiles` and at least one `PlannedKey::Line`.
  - `pub(crate) fn users_with_keys_in_image(&self) -> usize`: how many accepted users `keys_in_image` holds for.
  - `tmpfiles_conf` adds, after a user's home line when `keys_in_image` holds, `d <home>/.ssh 0700 <user> <primary group> -` and `f <home>/.ssh/authorized_keys 0600 <user> <primary group> - ` followed by each `Line` key and the two characters `\n`, all in the one file. `<user>` and `<primary group>` are `u.name` and `u.primary_group`, the owner and group the user's home line already writes (Implementation choices 6).
  - `home_lines` adds the last two § 4 comment lines only when some user's `keys_in_image` holds.
  - `keys_lines`: `KEYS_COMMENT` becomes the two § 4 lines, verbatim; it lists only users with keys on the host for whom `keys_in_image` does not hold; `# Scan with --preserve ssh-keys to put them in the image.` follows when `preserved_ssh_keys` is false; `KEPT_KEYS_COMMENT` is deleted. Then one `# FIXME: SSH key for user <u> not written: the key <reason>: <shown_key>` per `Refused` key, for every user.
- Test: `crates/pipeline/src/render/users.rs` unit tests (update the `KEPT_KEYS_COMMENT` assertion near `:2211`), `crates/pipeline/tests/users_render_test.rs`; re-record the `insta` snapshots

- [ ] **Step 1: Failing tests.** The integration tests read the staged file through a helper that runs `write_users_tmpfiles` into a temp dir and returns the file's text. They put a key that no collector line could hold straight into the user's `ssh_keys` array in the snapshot.
  - `tmpfiles_key_refusals` (unit, table-driven): empty, NUL, tab, CR, LF, U+0085, U+009B, U+2028 and U+2029 each give `Err`.
  - `tmpfiles_key_escapes_backslash_and_percent` (unit): `ssh-ed25519 AAAA a%b` gives `ssh-ed25519 AAAA a%%b`; `command="echo a\nb" ssh-ed25519 AAAA c` (literal backslash and `n`) gives `command="echo a\\nb" ssh-ed25519 AAAA c`; quotes and spaces unchanged.
  - `keys_in_image_mixed_users` (unit, `users.rs`): a plan with alice (a `Tmpfiles` home, one accepted and one refused key) and bob (kept keys, a home the image does not create): `keys_in_image("alice")` holds, `keys_in_image("bob")` does not, and `users_with_keys_in_image()` is 1.
  - `tmpfiles_conf_writes_keys` (`users_render_test.rs`, `spec_host()`, whose alice has primary group `appgrp`): alice with two accepted keys gets exactly `d /var/home/alice/.ssh 0700 alice appgrp -` and one `f /var/home/alice/.ssh/authorized_keys 0600 alice appgrp - ` line whose argument is both keys, each followed by `\n`; no line's group field is `alice`. Users with home rule `Exists` or `NotCreated` get no key lines and appear in the keys comment.
  - `refused_keys_render_fixme` (`users_render_test.rs`, table-driven over the nine inputs of `tmpfiles_key_refusals`): alice with one accepted key and the refused input. The users block has exactly one line beginning `# FIXME: SSH key for user alice not written: the key <reason>: `, it is one line, and the block holds none of the input's raw control or line-break characters; the staged `f` argument is the accepted key and `\n`, nothing else.
  - `refused_key_fixme` (`users_render_test.rs`): one accepted and one refused key for one user: the accepted key is on the `f` line, the FIXME shows the refused key's sanitized text, and the user is not in the keys comment. Every key refused: no `.ssh` or `f` line, the FIXMEs, and the user is in the keys comment.
  - `keys_comment_states` (`users_render_test.rs`): the two extra home comment lines only with an `f` line; the `--preserve ssh-keys` line only when `preserved_ssh_keys` is false; no `KEPT_KEYS_COMMENT` text anywhere.
  - `fleet_keys_follow_home_lines` (`users_render_test.rs`): when the accounts phase runs before the packages (`creates_before_packages`), the `COPY`, its comments, the keys comment and the FIXMEs come after the packages with the home lines (§ 4, Fleet).
  - `mixed_users` Containerfile part (`users_render_test.rs`, shared fixture `mixed_users_snapshot()`: alice from `spec_host()`, primary group `appgrp`, with one accepted and one refused key and a `Tmpfiles` home; bob with kept keys and a home the image does not create): the keys comment lists bob and not alice; alice's FIXME is there; the staged file has `.ssh` and `f` lines for alice only, with group `appgrp`. Tasks 3, 4 and 6 add their assertions to this test.
- [ ] **Step 2: Run** the Task 1 filters. Expected: compile errors.
- [ ] **Step 3: Implement.** Put the `Refused` reasons in named constants (`"is empty"`, `"holds a line break or control character"`).
- [ ] **Step 4: Run** the filters; `cargo insta review` and read the diff (only the users block may change). Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): write kept SSH keys into the image under Image delivery`.

### Task 3: Kickstart and blueprint leave image keys to the image [Rust]

Spec: § 6, § 8 (the one-accepted-one-refused and mixed-users bullets, the kickstart and blueprint tests).

**Files:**
- Modify: `crates/pipeline/src/render/users.rs` (`render_kickstart` and `render_blueprint_toml` build `ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::default())`, as the blueprint's gid workaround already does, and per the § 6 table: when `keys_in_image(u)` holds, the kickstart writes `# SSH keys for user <u> are in the image.` and no `sshkey` lines, and the blueprint writes `# SSH keys for <u> are in the image.` and no `key =` or NOTE line; every other user, and Provisioning, unchanged)
- Test: `crates/pipeline/src/render/users.rs` unit tests (the kickstart and blueprint tests near `:2072-2175`), `crates/pipeline/tests/users_render_test.rs`

- [ ] **Step 1: Failing tests.**
  - `kickstart_and_blueprint_follow_keys_in_image` (table-driven): Image with an accepted key: the comment, no `sshkey`, no `key =`, the `user` line and table otherwise unchanged (password, groups, gid workaround, `%post` administrators). Image with every key refused: today's `sshkey` and `key =` lines. Image with a home not created: today's lines. Provisioning: today's output byte for byte.
  - `refused_key_fixme` gains: the kickstart and blueprint carry neither the accepted nor the refused key.
  - `mixed_users` gains: the kickstart has bob's `sshkey` lines, alice's "in the image" comment, and no `sshkey` for alice.
- [ ] **Step 2: Run** the Task 1 filters. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters; review the kickstart and blueprint `insta` diffs. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): keep the kickstart and blueprint from writing keys the image holds`.

### Task 4: `CredentialsInImage`, the audit and report notices, the ownership row [Rust]

Spec: § 5 (the type, the audit and HTML bullet, the ownership notice bullet), § 8 (`credentials_in_image` and ownership notice bullets, the mixed-users ownership row).

**Files:**
- Modify: `crates/pipeline/src/render/users.rs` (`pub struct CredentialsInImage { pub hashes: bool, pub keys: bool }` with the § 5 derives; `pub fn credentials_in_image(snap: &InspectionSnapshot) -> CredentialsInImage`, `hashes` from today's `writes_preserved_hash`, `keys` from `users_with_keys_in_image() > 0`; `preserved_hash_in_image` deleted; `pub const KEPT_KEYS_NOTICE: &str` with the § 5 sentence verbatim)
- Modify: `crates/pipeline/src/render/audit.rs`, `crates/pipeline/src/render/report.rs` (`PRESERVED_HASH_NOTICE` when `hashes`, then `KEPT_KEYS_NOTICE` when `keys`)
- Modify: `crates/pipeline/src/render/ownership.rs` (`ImageUsers { credentials: CredentialsInImage, users_with_keys: usize }`; `notice_clauses` unchanged), `crates/pipeline/src/render/ownership_notice.rs` (the "Local Users in the Image" row "The image contains SSH keys kept by this scan: their holders can log in to every machine built from it." when `credentials.keys`)
- Modify: `crates/refine/src/projection/decisions.rs` only as far as it calls `preserved_hash_in_image`, to keep this commit compiling: call `credentials_in_image(&snap).hashes` until Task 6
- Test: `crates/pipeline/tests/users_render_test.rs` (replace the three `preserved_hash_in_image` tables near `:941`, `:1063`, `:1139`), the ownership notice tests

- [ ] **Step 1: Failing tests.**
  - `credentials_in_image_table`: none `{false,false}`; preserved hash `{true,false}`; kept keys `{false,true}`; both `{true,true}`; a refine-set password with kept keys `{false,true}`; every key refused `{false,false}`; Provisioning `{false,false}`.
  - `audit_and_report_credentials_notices`: each of the four flag states gives the hash sentence, the keys sentence, both with the hash one first, or neither, in the Markdown audit and the HTML report.
  - `ownership_keys_row` (unit, in the ownership notice tests, which may call the crate-private count): the row with `keys`, not without; `users_with_keys` equals `users_with_keys_in_image()`; `notice_clauses()` is equal with and without `keys`.
  - `mixed_users` gains: the audit has `KEPT_KEYS_NOTICE`; the ownership notice has the keys row; `OwnershipPlan::from_snapshot(..).image_users` has `users_with_keys` 1.
- [ ] **Step 2: Run** the Task 1 filters and `cargo test -p inspectah-pipeline --lib ownership`. Expected: compile errors.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): name kept SSH keys in the image in the audit and ownership notices`.

### Task 5: The keyed export warning and its header contract [Rust + Frontend]

Spec: § 5 (Export warnings, Catalog contract for `image_holds_kept_ssh_keys`), § 8 (Header contract, the ownership `export_warnings` bullet).

**Files:**
- Modify: `crates/pipeline/src/export_warning.rs` (`pub enum ExportMessage` exactly as § 5's sketch, `#[serde(tag = "key")]`, variant `ImageHoldsKeptSshKeys { users: usize }` renamed `image_holds_kept_ssh_keys`; `ExportWarning`'s `text: String` becomes a private `#[serde(flatten)]` body that is either `{ text }` or the message; `pub fn notice_message(message: ExportMessage) -> Self`; `pub fn message(&self) -> Option<&ExportMessage>`; `text()` returns `Option<&str>`; `Display` prints `Notice: ` and `inspectah_core::catalog::sentence(message)` for a keyed entry; update every `text()` caller)
- Modify: `crates/pipeline/src/render/ownership_notice.rs` (`export_warnings` appends `ExportWarning::notice_message(ExportMessage::ImageHoldsKeptSshKeys { users })` after the counts and the after-deployment notice when `credentials.keys`), `crates/refine/src/session.rs` (the "two entries at most" comment near `:6010` becomes three)
- Modify: `crates/cli/src/commands/scan.rs` (`print_export_notices`, near `:1087`: right after the ownership counts line, print each entry of `ownership_notice::export_warnings` for the same plan whose `message()` is `Some`, through `Display`)
- Modify: `crates/core/src/catalog/en.json` and its UI copy (`image_holds_kept_ssh_keys`: label "SSH keys in the image", the § 5 sentence verbatim with `{users}`)
- Modify: `crates/core/src/catalog/tests.rs`: `KEYS_OUTSIDE_CORE` gains the key, and its doc comment names the owning type, `inspectah_pipeline::export_warning::ExportMessage`. Typed outside-core examples (Implementation choices 7): a new `OUTSIDE_CORE_MESSAGES: &[&str]` holds, as JSON text, the whole serialized message of each outside-core key whose owning type tags it with `key` or gives it a field that is not a string; `outside_core_messages()` parses that entry for a key listed there and builds today's `{"kind": key}` form with `OUTSIDE_CORE_FIELDS` for the rest. Its one entry is `{"key":"image_holds_kept_ssh_keys","users":2}`, the serialized `ExportMessage`, so the fixture acceptance check near `:1339` matches it exactly.
- Modify: `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json` (one case: `message` `{"key":"image_holds_kept_ssh_keys","users":2}`, the sentence with 2)
- Test: `crates/pipeline/src/export_warning.rs` unit tests, `crates/web/src/handlers.rs` unit tests, `crates/web/tests/api_test.rs`, `crates/cli/src/commands/scan.rs` unit tests (`scan_stderr_count`, near `:2608`)

- [ ] **Step 1: Failing tests.**
  - `export_message_key_is_the_catalog_key` (unit, `export_warning.rs`): `serde_json::to_value` of the variant has `key` `image_holds_kept_ssh_keys`, and `inspectah_core::catalog::label` knows it.
  - `export_message_matches_the_render_fixture` (unit, `export_warning.rs`): reads `catalog-render.json` with `include_str!`, as core's catalog tests do, finds the case whose message has `key` `image_holds_kept_ssh_keys`, and asserts `serde_json::to_value(ExportMessage::ImageHoldsKeptSshKeys { users: 2 })` equals its `message` and `inspectah_core::catalog::sentence` of the variant equals its `sentence`.
  - `keyed_entry_serializes_flat`: `notice_message(ImageHoldsKeptSshKeys { users: 2 })` serializes to `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}` and deserializes back equal; `Display` gives `Notice: ` and the catalog sentence with 2.
  - `warnings_header_value_carries_keyed_entries` (`handlers.rs`): a keyed entry among text entries round-trips through `warnings_header_value`, and the size cap counts its serialized bytes.
  - `export_header_names_kept_keys_by_key` (`api_test.rs`): an Image-delivery session whose snapshot kept keys for one user exports with an `x-export-warnings` array holding `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":1}` exactly and no `text` on it, and no entry whose `text` contains `SSH`; the same session under Provisioning has no keyed entry.
  - `scan_stderr_count` gains three cases: an Image-delivery snapshot with kept keys for one user prints `Notice: ` and the catalog sentence with 1 exactly once, on the line right after the ownership counts line; the same snapshot under Provisioning, and an Image-delivery snapshot with no kept keys, print no such line.
  - `mixed_users` gains: `export_warnings` ends with the keyed entry, `users` 1.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib export_warning`, `cargo test -p inspectah-web --lib handlers`, `cargo test -p inspectah-web --test integration api_test::export_header`, `cargo test -p inspectah-core --lib catalog`, `cargo test -p inspectah-cli --bin inspectah scan_stderr_count`. Expected: compile errors.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters, `cargo test -p inspectah-cli --test integration not_carried_parity_test::` as a regression check (its helper filters out every entry `ownership_notice::export_warnings` returns, the keyed one included, so it does not prove the CLI prints it), and from `crates/web/ui` `npx vitest run src/catalog`, which renders the new fixture case. Expected: PASS.
- [ ] **Step 5: Commit** `feat(export): send the kept SSH keys fact as a catalog key in export warnings`. The commit touches `crates/web/ui/` (the catalog copy and the fixture), so the pre-commit hook runs Vitest as well as the cargo gates.

### Task 6: The refine view fields [Rust + Frontend]

Spec: § 5 (Refine bullet, Catalog contract for the three UI keys), § 7 (the field, its derivation), § 8 (`image_users_without_login` bullet, Catalog, Refine and web).

**Files:**
- Modify: `crates/pipeline/src/render/users.rs` (`ContainerfileUserPlan::users_without_login(&self) -> Vec<String>`: accepted users, in plan order, whose `password` is `None` or `NotCrypt` and for whom `keys_in_image` does not hold, a refine-set password counting as a password; `pub fn image_users_without_login(snap: &InspectionSnapshot) -> Vec<String>`, empty under Provisioning)
- Modify: `crates/refine/src/projection/{decisions.rs,types.rs}`, `crates/web/src/{web_types.rs,adapter.rs}` (`preserved_hash_in_image: bool` becomes `credentials_in_image: CredentialsInImage`; add `image_users_without_login: Vec<String>` with § 7's doc comment)
- Modify: `crates/web/ui/src/api/types.ts` (`credentials_in_image: { hashes: boolean; keys: boolean }`, `image_users_without_login: string[]`), `crates/web/ui/src/test-utils/emptyView.ts`, the e2e fixtures and every other file `grep -rln preserved_hash_in_image crates` lists, `UsersGroupsSection.tsx` reading `credentials_in_image.hashes` where it read the old field, its alert text unchanged until Task 7
- Modify: `crates/core/src/catalog/en.json` and its UI copy (`preserved_hashes_in_image`, `kept_ssh_keys_in_image`, `image_user_without_login`, each a `label` and a plain `sentence`; the texts are in Implementation choices 2), `crates/core/src/catalog/tests.rs` (`KEYS_OUTSIDE_CORE`; `OUTSIDE_CORE_FIELDS` `("image_user_without_login", &[("name", "appuser")])`), `catalog-render.json` (one case each)
- Test: `crates/pipeline/tests/users_render_test.rs`, `crates/refine/tests/users_integration_test.rs` (near `:390`), `crates/web/tests/api_test.rs` (near `:6994`)

- [ ] **Step 1: Failing tests.**
  - `image_users_without_login_table` (`users_render_test.rs`): no password and no keys gives the user; keys only, none; password only, none; refine-set password, none; every key refused and no password, the user; Provisioning, empty.
  - `mixed_users` gains: `image_users_without_login` holds bob (no password, keys not in the image) and not alice.
  - `users_integration_test.rs` and `api_test.rs`: the view carries `credentials_in_image` `{hashes, keys}` and `image_users_without_login` for an Image-delivery session with kept keys and a passwordless user, and neither old field name appears in the serialized view.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration users_render_test::`, `cargo test -p inspectah-refine --test integration users_integration_test::`, `cargo test -p inspectah-web --test integration api_test::`, `cargo test -p inspectah-core --lib catalog`. Expected: compile errors.
- [ ] **Step 3: Implement**, then re-record or edit the fixtures and run `npx vitest run` for the touched Vitest files.
- [ ] **Step 4: Run** the filters and `grep -rn preserved_hash_in_image crates`; the grep returns nothing. Expected: PASS.
- [ ] **Step 5: Commit** `feat(refine)!: replace preserved_hash_in_image with credentials_in_image and add image_users_without_login`.

### Task 7: The credentials alert and the no-login warning [Web frontend]

Spec: § 5 (Refine bullet), § 7 (the warning, its wording changes).

**Files:**
- Modify: `crates/web/ui/src/components/UsersGroupsSection.tsx` (the inline alert's English moves out: it shows `catalogSentence` of `preserved_hashes_in_image` when `hashes` and of `kept_ssh_keys_in_image` when `keys`, hash first, nothing when neither; under the Image choice, when `image_users_without_login` is not empty, an inline warning titled with the `image_user_without_login` label, an intent sentence, then one `catalogSentence({ kind: "image_user_without_login", name })` per user)
- Test: `crates/web/ui/src/components/__tests__/UsersGroupsSection.test.tsx`

- [ ] **Step 1: Failing tests.** `credentials alert` for neither flag (no alert), hashes, keys, and both (two sentences, hash first). `no-login warning`: shown under Image with two users, one sentence each holding the name; absent under Provisioning; absent when the list is empty; the intent sentence says SSH keys kept by the scan go into the image under Image delivery.
- [ ] **Step 2: Run** `npx vitest run src/components/__tests__/UsersGroupsSection.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Names render as text, never as markup. The intent sentence is UI copy, not API text: Implementation choices 3.
- [ ] **Step 4: Run** the file. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): show the credentials in the image and users who cannot log in`.

### Task 8: Keyed entries in the export warnings client [Web frontend]

Spec: § 5 (Export warnings, the client paragraph), § 8 (Header contract, the Vitest case).

**Files:**
- Modify: `crates/web/ui/src/api/exportWarnings.ts` (an entry with a string `key` the catalog knows, by `isCatalogKey`, becomes `{ kind, text: catalogSentence(entry) }`; an entry with an unknown key, or with neither `key` nor a string `text`, marks the header unreadable as today; the module comment names the keyed form)
- Test: `crates/web/ui/src/api/__tests__/exportWarnings.test.ts` (create if absent), `crates/web/ui/src/components/__tests__/ExportDialog.test.tsx`

- [ ] **Step 1: Failing tests.** `parses_keyed_entries`: `[{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}]` gives one notice whose text is the catalog sentence with 2. An unknown key gives the unreadable failure. A mixed array keeps order. `ExportDialog` shows the keyed notice's sentence.
- [ ] **Step 2: Run** `npx vitest run src/api src/components/__tests__/ExportDialog.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): read keyed entries in the export warnings header`.

### Task 9: The ignored build test key cases [Rust]

Spec: § 8 (`users_build_test.rs`), § 3 Criteria 2.

**Files:**
- Modify: `crates/pipeline/tests/users_build_test.rs` (two `#[ignore]` cases, each run against `INSPECTAH_BUILD_TEST_BASE` as the module docs say; the module docs gain them and the lint comparison)

- [ ] **Step 1: Write the cases.**
  - `keys_create`: `spec_host()`'s `alice`, whose primary group is `appgrp`, with two keys, `ssh-ed25519 AAAA... a%b` and `command="echo a\nb" ssh-ed25519 AAAA... c` with a literal backslash and `n`. Build; then in the image run `systemd-tmpfiles --create /usr/lib/tmpfiles.d/inspectah-users.conf` and, in a fresh container, `systemd-tmpfiles --create` with no file named; after each, `stat -c '%a %U %G'` gives `700 alice appgrp` for `/var/home/alice/.ssh` and `600 alice appgrp` for `authorized_keys`, and the file's bytes equal the two keys as kept, each followed by one `\n`, the backslash and `n` two characters, the last byte `\n`.
  - `keys_existing_file`: the same `alice`; seed `/var/home/alice/.ssh/authorized_keys` with other bytes, run `systemd-tmpfiles --create`, and the bytes are unchanged.
  - Both cases capture `bootc container lint` output and compare it with a keyless build of the same base by warning name and path, not by exit status.
- [ ] **Step 2: Check** `cargo test -p inspectah-pipeline --test integration users_build_test:: -- --list` lists both as ignored; the default run passes. They run in Task 11.
- [ ] **Step 3: Commit** `test(render): build and run the users tmpfiles file with kept keys`.

### Task 10: Docs, skills and CHANGELOG [Docs]

Spec: § 9.

**Files:**
- Modify: `docs/how-to/review-and-refine.md` (near `:611-618`: the how-to for testing the users block with preserved keys; under Image, keys kept with `--preserve ssh-keys` are in the image and written to `authorized_keys` on first boot, and the kickstart and blueprint carry none for those users; the "provision them at install time" advice stays for Provisioning and for keys the image does not hold; the no-login warning and how to clear it)
- Modify: `docs/reference/known-limitations.md` (near `:31`: "SSH keys are not in the image" is true of Provisioning only; the blueprint's one-key limit no longer applies to image users)
- Modify: `process-docs/skills/instruction-line-values.md` § Out of Scope (`authorized_keys` content is built onto a tmpfiles line and proved by `TmpfilesKey`)
- Modify: `process-docs/skills/refine-export-warnings-header.md` (the keyed entry: `kind`, `key` and typed fields, no `text`; `ExportWarning::notice_message`; the ownership producer's list gains `image_holds_kept_ssh_keys`; the client renders it from the catalog)
- Modify: `process-docs/skills/real-host-validation-runs.md` (the preserved-scan step near `:106-125`: "Keys do not go into the image" becomes the § 8 checks; the image-builder disk route, its one allowed attachment, the check that the disk is detached or the extra VM gone, then revert; the key-pair generation and the fallback-disabled `ssh` line)
- Modify: `process-docs/skills/codebase-layout.md` only if a file was added
- Modify: `CHANGELOG.md` `## [Unreleased]` under Changed, per `process-docs/changelog-policy.md`, at most 80 words: `**Breaking: kept SSH keys go into the image under Image delivery**`: § 9's sentence, then "Export again to get the new users block, kickstart and blueprint." (Implementation choices 4)

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Check.** `grep -rn "SSH keys are not part of this image\|KEPT_KEYS_COMMENT\|preserved_hash_in_image\|sshkey lines for the keys this scan kept" docs process-docs/skills` returns nothing outside dated run records.
- [ ] **Step 3: Commit** (docs-only, on the branch, `git commit --only <paths> -F <file>`) `docs: document kept SSH keys in the image under Image delivery`.

### Task 11: Real-host check on RHEL 9 and RHEL 10 [Real host]

Spec: § 8 (`users_build_test.rs` run, Real-host check, Claims the checks settle). Needs the hypervisor skill and `process-docs/skills/real-host-validation-runs.md` as updated in Task 10.

- [ ] **Step 1: Build test.** On the Mac's podman machine, the route the skill gives for the users build tests, run Task 9's cases once per base the run's scans target: `INSPECTAH_BUILD_TEST_BASE=registry.redhat.io/rhel9/rhel-bootc:latest` and `INSPECTAH_BUILD_TEST_BASE=registry.redhat.io/rhel10/rhel-bootc:latest`, each `cargo test -p inspectah-pipeline --test integration users_build_test -- --ignored --test-threads=1`. Record the release each tag resolved to (`VERSION_ID` from `podman run --rm <base> cat /usr/lib/os-release`) in the run record. Expected: both pass; the lint comparison names no new warning.
- [ ] **Step 2: Scan.** Generate a key pair on the Mac for this run. Add its public key to `appuser`'s `authorized_keys` beside driftify's planted line, and a second generated public key with the `command="echo a\nb"` option and a `%` in its comment. Scan with `--preserve ssh-keys`, refine to Image delivery, export. Check: the users block has the `COPY` of `inspectah-users.conf` and no "not in this image" comment for `appuser`; the staged file has an `f` line with both keys; `inspectah-users.ks` and `inspectah-users.toml` have the "in the image" comment for `appuser` and no `sshkey` or `key =` line.
- [ ] **Step 3: Route 1, `bootc install to-existing-root`,** booted, as the skill already does.
- [ ] **Step 4: Route 2, a bootc-image-builder disk** built with `inspectah-users.toml`, attached to the guest as a second disk or as a new VM, and booted. That attachment is the one VM configuration change allowed for this check beyond start, stop and revert (Mark Russell, 2026-12-18). After the first-boot checks, detach the disk, or delete the VM made for it, and confirm it: the guest's configuration lists only the disks it had before the run, and the hypervisor lists no VM made for this check. Then revert the guest's snapshot. The run record states both.
- [ ] **Step 5: On first boot of each route:**
  1. `ssh -o IdentitiesOnly=yes -o IdentityAgent=none -o PreferredAuthentications=publickey -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -i <generated key> appuser@<vm>` logs in. On failure, read `sshd -T` (`usepam`, `authorizedkeysfile`) and `chage -l appuser` before changing anything.
  2. `systemctl show -p After sshd.service` and the boot journal show sshd starting after `systemd-tmpfiles-setup.service` finished.
  3. `stat -c '%a %U %G'` on `/var/home/appuser`, `.ssh` and `authorized_keys` gives `700`, `700`, `600`, owner `appuser` and group `appuser`'s primary group (`id -gn appuser` on the guest); `cmp` with the expected bytes passes.
  4. Before any relabel: `matchpathcon /home/appuser/.ssh /var/home/appuser/.ssh` and `ls -Zd /var/home/appuser/.ssh /var/home/appuser/.ssh/authorized_keys` show `ssh_home_t`.
- [ ] **Step 6: Record** the run under the skill's run-record form, naming which § 3 **recalled** claims each result settled; put no key material or hash in the record. If any check fails, stop and report: § 11 names the evidence that would change the design.
- [ ] **Step 7: Commit** (docs-only) the run record, `docs(skills): record the kept SSH keys real-host run`.

---

## Implementation choices

The spec does not settle these; the plan does, and each task named carries the choice.

1. **The staged file is written by `write_users_tmpfiles` beside the sysusers stager** (Task 1), not by `configtree::staged_writes`, because `staged_writes(snap)` takes no uploads and the users plan does; the sysusers stager is the existing writer that takes them, in both the scan render and refine's export.
2. **The three UI catalog sentences** (Task 6; Mark Russell, 2026-12-18), from § 5 and § 7: `preserved_hashes_in_image` is today's `PRESERVED_HASH_NOTICE`; `kept_ssh_keys_in_image` is `KEPT_KEYS_NOTICE`; `image_user_without_login` has label "No password or SSH key" and sentence "{name} has no password or SSH key in the image, so it cannot log in to a machine built from it. Set a password for it, or scan again with `--preserve password-hashes,ssh-keys`."
3. **The no-login warning's intent sentence** (Task 7; Mark Russell, 2026-12-18) is "Under Image delivery, a user logs in with a password set here or kept by the scan, or with SSH keys the scan kept, which go into the image." It replaces the earlier consult's "SSH keys are never in the image" (§ 7). It is fixed UI copy beside catalog sentences, not API text.
4. **The CHANGELOG entry carries a `Breaking:` label** (Task 10; Mark Russell, 2026-12-18). § 9 files it under Changed without one, but the same snapshot now exports a different kickstart and blueprint, which the policy counts as an output format change. It says to export again, not to re-scan: no schema changes.
5. **`ExportWarning::text()` returns `Option<&str>`** (Task 5), so a caller cannot read a keyed entry as English by accident; the CLI and tests that need the display form use `Display`.
6. **The `.ssh` and `authorized_keys` lines take the user's planned primary group** (Task 2), as the home line does (`u.primary_group`). § 3 writes `<user> <group>` only through an example user whose primary group shares its name; a user such as `spec_host()`'s `alice`, in group `appgrp`, has no group of its own name.
7. **Outside-core catalog examples can be whole typed messages** (Task 5). The catalog harness builds an outside-core example as `{"kind": key}` with string fields, and the render fixture is compared exactly, so it cannot hold `ExportMessage`'s `key` tag and numeric `users`. `OUTSIDE_CORE_MESSAGES` carries the serialized message, and a pipeline test ties it to the enum.

## Backlog items

Searched the open inspectah backlog by filename (`ssh`, `key`, `users`, `image-deliver`, `tmpfiles`) on 2026-12-18. None covers this change. `inspectah-fleet-aggregate-takes-each-users-fields-from-the-first-host-that-has-it` is the separate fleet merge item § 10 names as cut; this plan does not close it.
