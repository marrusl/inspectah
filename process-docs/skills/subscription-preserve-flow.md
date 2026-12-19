# Subscription Preserve Flow

How RHEL entitlement certs flow from host to scan output, and how cert
expiry is parsed and displayed.

## Host filesystem sources

The `SubscriptionInspector` collects from these paths:

| Path | Contents | Required? |
|------|----------|-----------|
| `/etc/pki/entitlement/*.pem` | Entitlement cert+key pairs (matched by serial number) | Yes (at least one matched pair) |
| `/etc/rhsm/rhsm.conf` | RHSM client configuration | Yes |
| `/etc/rhsm/ca/*.pem` | CA certificates for CDN validation | Yes |
| `/etc/yum.repos.d/redhat.repo` | Repo definitions for RHEL content | Yes |
| `/etc/pki/consumer/cert.pem` | Consumer identity cert (metadata only, not collected) | No |

Missing any required item sets `section.incomplete = true` and emits a
warning. The consumer cert is used only to extract `org_id`,
`system_uuid`, and `rhsm_server` metadata.

## Pipeline: inspector -> types -> snapshot -> rendering

1. **Inspector** (`crates/collect/src/inspectors/subscription.rs`):
   `SubscriptionInspector::inspect()` collects PEM files, base64-encodes
   content into `SubscriptionFile` structs, parses X.509 cert expiry
   from entitlement certs, evaluates bundle completeness by serial-number
   matching, and returns `SectionData::Subscription(SubscriptionSection)`.

2. **Types** (`crates/core/src/types/subscription.rs`):
   - `SubscriptionFile` — path, base64 content, size, `cert_expiry: Option<time::OffsetDateTime>`
   - `SubscriptionSection` — vecs of files, `earliest_expiry: Option<time::OffsetDateTime>`,
     `incomplete: bool`, org metadata, source hostname
   - `EntitlementPair` — cert+key matched by serial number (not serialized)
   - Expiry serializes as RFC 3339 via `time::serde::rfc3339::option`

3. **Snapshot** (`crates/core/src/snapshot.rs`):
   - `subscription: Option<SubscriptionSection>` — the full section data
   - `preserved_subscription: bool` — flag set by scan CLI when `--preserve subscription`

4. **Rendering surfaces:**
   - CLI scan summary (`crates/cli/src/commands/scan.rs`): `build_sensitivity_notice()` calls
     `format_cert_expiry_line()` to show expiry date, days remaining, and warnings
   - README (`crates/pipeline/src/render/readme.rs`): subscription build instructions section
     includes a blockquote with expiry date and warning level
   - Secrets review (`crates/pipeline/src/render/secrets.rs`): documents mount commands
     (does not currently show expiry)

## Cert expiry parsing

**Crate:** `x509-parser` 0.18 (already in `crates/collect/Cargo.toml`).
`test_real_cert_subject_issuer_and_expiry_parse` feeds it a real
certificate; run it after any bump of the crate.

**Flow:** For each entitlement PEM that is not a key file (`-key.pem`):
1. Base64-decode the stored content back to raw PEM text
2. Extract DER bytes from PEM markers (`pem_to_der()` helper)
3. Parse X.509 with `x509_parser::parse_x509_certificate()`
4. Read `validity().not_after.timestamp()` -> epoch seconds
5. Convert to `time::OffsetDateTime::from_unix_timestamp()`
6. Set `cert_file.cert_expiry = Some(expiry)`
7. Track the earliest expiry across all certs -> `section.earliest_expiry`

**Why earliest:** Multiple entitlement certs can exist (different serials
for different content sets). The earliest expiry is the binding constraint
because *any* expired cert breaks the builds that need that content set.

## Display thresholds

| Condition | CLI output | README output |
|-----------|-----------|---------------|
| > 7 days remaining | `Subscription certs expire: YYYY-MM-DD (N days)` | Informational blockquote |
| 1-6 days remaining | `⚠ ... expire: ... — rebuild soon` | WARNING blockquote |
| Already expired | `⚠ ... EXPIRED: ... — will not work on unregistered systems` | WARNING + "Re-scan with fresh certs" |
| No expiry available | Line omitted | Section omitted |

## Gotchas

- **Key files skipped:** Files ending in `-key.pem` are private keys, not
  certificates. The parser skips them (they have no `Not After` field).

- **Malformed PEM gracefully skipped:** If a `.pem` file can't be decoded
  or parsed as X.509, parsing continues silently. The cert just won't have
  an expiry. This is intentional — broken certs shouldn't block the scan.

- **Symlink boundary checks:** All collected files go through
  `is_symlink_safe()` which follows the full symlink chain and rejects
  paths that resolve outside `/etc/pki/entitlement`, `/etc/rhsm`, or
  `/etc/yum.repos.d/redhat.repo`.

- **`time` crate, not `chrono`:** The codebase uses `time` 0.3 for all
  datetime handling; `chrono` is no longer a dependency. Don't add it back.

- **CLI crate needs `time` dependency:** The `format_cert_expiry_line()`
  function in scan.rs uses `time::format_description` and
  `time::OffsetDateTime::now_utc()`. The CLI crate has `time` in its
  Cargo.toml with the `formatting` feature.

## rhsm.conf in the config section

The config inspector sees `rhsm.conf` separately from the subscription
inspector, through `rpm -Va`. Registration rewrites the packaged
`proxy_port =` line to `proxy_port =-1`, so every registered RHEL host
reports the file `S.5....T.` though no one configured it (measured on
RHEL 9.8 and 10.2, installer registration, 2026-12-19; the bootc base
images show only `T`). An empty `proxy_port` and `-1` count as the same
value (Mark Russell, 2026-12-19).

`config/rhsm_proxy_port.rs` drops the file's `rpm -Va` row only when
that rewrite is its sole difference. The scan holds no packaged copy, so
it puts the packaged line back in place of each `proxy_port = -1` line
and compares the SHA-256 with `%{FILEDIGESTS}` from `rpm -qf`. A file
with any other change fails the digest and stays modified, `-1` line and
all. Keep it scoped to this key in this file: moving the whole file to
machine state would hide a real proxy or Satellite setting.

The rpm inspector applies it (`drop_registration_rewrite`, called in
`rpm/mod.rs` right after `parse_rpm_va`), so the row leaves `rpm.rpm_va`
itself, not just the config section. Every consumer reads `rpm_va`: the
config section's modified-file branch, `names_with_changed_files` in
`render/not_carried.rs` (the Containerfile's "has changed files", refine's
`changed_files`) and the fleet merge. Dropping only the config row left
the package listed as having changed files. The row is dropped only when
its flags are size, digest and mtime alone (`S`, `5`, `T`); with any other
flag set (mode, owner, group, link, device, capabilities, `?`) the row
stays, and the config row with it.

- The file is read only after `admit::may_read_to_decide`, the admission
  config collection uses: an `rhsm.conf` linked out of `/etc` or to
  another section's file is never opened, stays modified, and gets the
  config section's usual withheld-link warning.
- The row is dropped only when the collected file ownership lists
  `rhsm.conf`. The config section's `/etc` walk skips only listed files
  and files with a row, so with the ownership query failed (or leaving
  the file out) a dropped row would turn the file into an `Unowned`
  config row and carry the rewrite into the image.
- A line with leading whitespace never matches: in the INI syntax
  subscription-manager reads, it continues the previous value.
- A package with a non-SHA-256 digest never matches, so the file stays
  modified.
- Mocks that put `rhsm.conf` in `rpm -Va` must answer the `rpm -qf` digest
  query, or the row is kept (the mock's unmatched command fails). The
  host and fleet regressions in `pipeline/tests/not_carried_aggregate_test.rs`
  collect through the rpm and config inspectors, so they check both
  records together.
