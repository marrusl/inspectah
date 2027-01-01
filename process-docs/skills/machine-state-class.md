---
name: machine-state-class
description: Files that belong to one machine (credentials, host identity) are a class with one rule table, one read gate every inspector reads through, one admission point in the config inspector, validation at every load and write, a fleet merge that keeps carriable members with their variants and withholds every other class path, and provisioning notices on both export paths.
---

# The machine-state class

Spec: `process-docs/specs/implemented/2026-11-21-machine-state-class.md`.

## The rules live in one table

`inspectah_core::machine_state::RULES` maps path patterns to members, first
match wins. `classify_path` normalizes first (`normal_path`: drop empty and
`.` components, refuse `..` and control characters), so `etc/x`, `/etc/./x`
and `/etc//x` are one path. The collector, the stager's guard and
`validate` all read this table; never add a second list of member paths.
A member is either:

- **withheld** (`RuleTarget::Withheld`): content never held. Every
  credential (`HostCredential`), and the identity files a copy always
  breaks (machine-id, Insights state, `lvm/devices`). Recorded as a
  `WithheldConfigEntry`, which has no `content` and no `include` field.
  Credentials are never overridable (Mark Russell, 2026-11-21).
- **carriable** (`RuleTarget::Carriable`): a `ConfigFileEntry` decided
  with the reason `machine_state { member }`, excluded by default
  (`Disposition::decided(false, Some(DefaultReason::MachineState { .. }))`);
  overridable at `warn` or `plain`. An operator edit (`with_edit`) keeps
  the reason, so an included row keeps its member and its level. Only the
  member's own path holds that entry (`validate` refuses one anywhere
  else). Another name for a carriable member screens as
  `Screened::CarriableAlias`, and the gate's `read_file` refuses it as
  that member, unopened. Another name is any path that is not the
  member's own but names its file: one that resolves to the member's
  path (a link, a chain of links, a directory link above it:
  `/etc/myhost -> hostname`, `app.service.d/override.conf ->
  /etc/hostname`); a hard link or bind mount of the member's file
  (`/etc/myapp/node-name` sharing `/etc/hostname`'s inode); and, when
  the member's own path is itself a link (`/etc/hostname ->
  /etc/hn.real`), the file it resolves to and every other name for
  that file. The last two come from `CarriableIdentity`, built once per
  scan beside the withheld inode set by statting each carriable rule's
  path: the resolved path where it differs from the member's own, and
  the `(dev, ino)` whatever the link count, since a bind mount leaves it
  at one and a hard link made after the build raises it. Only a regular
  file counts, so a missing member or one linked to `/dev/null` or a
  directory matches nothing. A withheld answer wins over an alias.
  Carriable rules are `Exact` (`every_carriable_rule_names_one_path`);
  a pattern rule would need the identity build to list its files. That one answer serves every collector: the
  config walk records the alias as a `WithheldConfigEntry` of the member
  that refine cannot include, and the units, sysctl, Compose and every
  other reader treat it as any refusal. Never resolve a carriable link
  in a collector instead; a second resolver leaves the other readers
  permissive (an included drop-in carried hostname content that way).
  The member's own path is `Carriable` whatever it resolves to, so a
  collector that records a member at its own path reads that path, not
  a directory link's spelling of it (`ConfigCollector::admit` reads
  `c.path` for a member). A member reached only through a directory
  link's spelling (`/etc/iscsi -> /etc/iscsi-live`) is withheld at its
  real path, unread.

Measured 2026-11-28, binary `d815a368`, `rhel10` (RHEL 10.2) after
driftify standard, `/etc/hostname` set to a marker name, then four
links planted before a plain scan:

| Link | Snapshot | Exports and image |
|---|---|---|
| `/etc/myapp/node-name -> /etc/hostname` | no row: the target is package-owned, so `is_rpm_owned_via_symlink` keeps it out of the unowned walk | not staged, absent |
| `chronyd.service.d/override.conf -> /etc/hostname` | no drop-in or config row; one Units warning `machine-state file left out: <path>` (the scan counts Units as degraded) | not staged, absent |
| `/etc/sysctl.d/90-alias.conf -> /etc/authselect/switchable-auth` | `config.withheld` row, member `authselect_switchable`; the sysctl section names it as not captured | not staged, absent |
| `/etc/myapp/real.conf -> real-target.conf` (control) | included config row with the target's content | staged and carried as a regular file |

The scan export and an unchanged refine export both built, and the
COPY-source check found nothing missing. Neither image holds the
hostname marker under `/etc`, `/usr/etc`, `/usr/lib/sysctl.d` or
`/usr/lib/systemd`. Refine answers `SetInclude` on the sysctl alias
with 422 `not carried: ... machine-state file (authselect_switchable)`,
and on the other two with 422 `unknown target`.

To add a member: a variant on `MachineStateMember` (or `CarriableMember`),
its `reason`, `notice` and JSON name in `types/machine_state.rs`, then a
rule. The tests fail until every variant has a rule and an answer.

The unowned walk's silent lists (`UNOWNED_EXCLUDE_*` in `walk.rs`) hold
noise only. A file that identifies a machine is a class member, recorded
visibly; never put one back on a silent list.

## Every inspector reads through the gate

`InspectionContext::executor` is a `ScreenedExecutor`. Its `read_file`:

1. screens the logical path, the resolved path (`resolve_final_target`, so
   ancestor directory links count) and the `(dev, ino)` against every file
   the withheld `Exact`, `Glob` and `Prefix` rules match on the host
   (`MachineStateScreen::build`, stat only), and the resolved path
   against the carriable rules, then the resolved path and inode against
   `CarriableIdentity` (`CarriableAlias`); a hit opens nothing;
2. reads two bytes and refuses a keytab header (`05 01`, `05 02`), on a
   regular file only; when those bytes can open a SEQUENCE in any
   spelling the classifier reads (`opens_der_sequence`: `30`, or a
   multi-byte universal constructed tag such as `3f 10` or `3f 80`) or
   start a keystore prefix (`may_open_keystore`), reads up to
   `DER_HEAD_MAX` (16 KiB) and refuses a DER private key, a PKCS#12
   archive or a Java or PuTTY keystore (`head_credential`:
   `der_credential` then `keystore_credential`, below); when that prefix
   opens an NSS database (`nss_key_records`: SQLite or Berkeley DB 1.85
   hash), it streams the whole file through `payload_credential` for the
   key records, since they can sit anywhere and the text read in step 3
   only fails on a binary file. It streams only a file within
   `READ_FILE_SIZE_CAP` by its metadata: the real executor's read refuses
   a larger one unread, so the stream would buy nothing, and a skipped
   stream still leaves step 3 checking whatever the read returns.
   `an_sqlite_file_over_the_read_cap_is_not_streamed` pins it.
   `der_credential` starts with the same
   predicate, and `may_open_keystore` is built from the same
   `KEYSTORE_PREFIXES` the classifier reads, so the sniff and the
   classifier cannot disagree; never sniff the first byte by hand. A
   new keystore format adds its prefix to `KEYSTORE_PREFIXES`, or the
   gate never reads far enough to see it. Keep the two-byte read
   first: `a_keytab_anywhere_is_refused_by_its_header` pins it;
3. reads the file and refuses a keystore or a whole-file private key
   (`credential_content`: `keystore_credential` on the first 16 KiB,
   `is_nss_key_database` on all of it, then `is_whole_file_private_key`),
   dropping the string.

A refusal is an `io::Error` carrying the member; `machine_state::refusal`
recovers it. Rules for a collector:

- Never map a read error to empty content and keep a row with the file's
  path: validation refuses that snapshot at the scan's own write. Skip the
  file and push `machine_state::left_out_reason(path)` as a degraded
  reason (see `scheduled.rs::read_noting_refusal`, `collect_env_files`).
- sysctl records `SysctlFileBody::Withheld { member }`, which still
  shadows by name.
- The only bypass is `ScreenBypass::SubscriptionSection`; a new one is a
  new variant, reviewed as such.
- `crates/collect/clippy.toml` refuses `std::fs` opens and copy,
  `Command::new` and `RealExecutor::new` in collect. `RealExecutor` has a
  private field and no `Default`, so it cannot be built by literal either.
  `run_scan` builds the only one and wraps it at once.
- `HostRead` (`read_head`, `open_regular`, `read_dir_raw`, `open_read`,
  `mount_id`) is not on `Executor`, and the gate does not implement it:
  no collector can make a partial or raw read. A collector that needs a
  magic number asks `Executor::file_magic`, which returns a `FileMagic`
  (`Elf`, `ArArchive`, `Shebang`, `Other`) and never bytes. No byte cap makes a
  prefix safe: a whole DER EC key fits in eight bytes. The gate screens
  the path as `read_file` does, then `open_regular` pins the target with
  `O_PATH` (no driver open: opening a watchdog arms it, a tape rewinds on
  close), refuses it by that handle's `fstat` unless it is a regular
  file, and reopens the pinned object, never the path, through
  `/proc/self/fd/<n>` with `O_NONBLOCK`, checking the read handle has the
  pinned `(dev, ino)`; without `/proc`, and off Linux, nothing is opened.
  Both `file_magic` and `open_regular` take a `FinalLink`: `Follow`
  follows a final link (the ELF walk, which reaches libraries through
  soname links), and `Seen { dev, ino }`, built with `FinalLink::seen`
  from the caller's `lstat`, adds `O_NOFOLLOW` to the pin, so a final
  link pins as itself and is refused as not a regular file, and refuses
  a pinned file whose `(dev, ino)` is not the one `lstat` saw. A
  collector that types a path from its `lstat` and then reads its magic
  (the unmanaged `/usr` classifier) passes `Seen`; otherwise a link
  swapped in between the two reads a file outside the walked tree. Only
  the final component is held: a directory above it swapped for a link
  before the `lstat` is not caught. A wrapping executor forwards the
  value; the parameter exists so none can drop it.
  The gate screens the handle's `(dev, ino)` against the withheld and
  carriable identities before reading, so a FIFO, device or member file
  swapped in after the path screen is refused unread, and a FIFO or
  device is never opened. The pin calls `open(2)`: std's `custom_flags`
  drops `O_PATH` on musl, whose `O_ACCMODE` includes it. The
  gate's own reads are the inventory's raw listings and mount ids, the
  keytab sniff, the magic-number check and `screen_payload`'s streaming
  read.
- A unit file or drop-in refusal is recorded through `unit_read_failure`
  (units inspector), so it reads `machine-state file left out: <path>`
  like every other collector's; the RPM section's repo and `gpgkey=` key
  readers push the same reason and the inspector returns `Degraded`.
- The subscription inspector reads `/etc/hostname` through the gate; only
  the RHSM material goes through its bypass.

## The inode inventory follows links, or the scan does not run

`MachineStateScreen::build` lists each withheld `Glob` and `Prefix`
rule's tree from the rule's directory, following directory links and
matching the rule against the logical spelling, so a member directory
that is a link elsewhere still puts the physical files in the inode set.
Each rule is read as an automaton (`RuleNfa`, a `Prefix` as its prefix
then `*`); its live positions after a directory's logical path are the
directory's `MatchState`. It descends only where the state is still
alive below, so the `/etc`-rooted `krb5.keytab.*` glob never walks
`/etc`. A link can give a directory a spelling the rule matches where
its own did not (`/etc/insights-client/.state -> .` makes
`registration.json` there `.state/registration.json`), so the walk keeps
every listing's states and skips a repeat only when an earlier state
`covers` the new one; otherwise it lists it again.

A listing is a `ListingKey`, `(dev, ino, mount id)`. Never key it on
the inode alone: two private bind mounts of one directory share its
inode but can show different entries, since a mount below one view
need not be below the other (`.a` and `.b` both binding `/srv/view`,
with a registration file mounted over an entry in `.b` only). The mount
id is `HostRead::mount_id`: on Linux the `mnt_id` line of
`/proc/self/fdinfo` for an `O_PATH` handle (Linux 3.15 and later, no
libc binding needed; `statx` `STATX_MNT_ID` needs 5.8 and has no musl
binding), `None` elsewhere. With no id, the directory is listed every
time it is reached; a link cycle through it then ends at the depth
limit as a gap. The inode set stays keyed by `(dev, ino)`, so every
alias of a member is withheld. In a mock, `with_bind_mount(path,
source, id)` makes a directory with `source`'s inode, its own entries
(`with_dir` at `path`) and its own mount id; every other path is on
`MOCK_ROOT_MOUNT`, and `with_mount_ids_unknown` makes every answer
`None`. A real bind mount takes root, so tests model it there.

Names come from `read_dir_raw`, never lossy. A UTF-8 name, a literal
U+FFFD included, is ordinary. A name that is not UTF-8 is fed to the
automaton with each invalid run as `PathSym::NotUtf8`, which only a
wildcard matches, and decided by what the entry is, statted first: a
regular file only when the rule `accepts` its whole path, a directory
only when a path below it is still `alive_below`, nothing else at all.
So `caf\xe9.crt` under `/etc/cockpit/ws-certs.d/` (rule `*.key`) is
skipped though the wildcard is still live after it; never decide a raw
name before knowing its type. Where the walk cannot finish (more than
32 directories deep, more than 65,536 entries, such a raw name that
could match, a directory it cannot list in full) it records a
`ScreenGap`: the gate then withholds every path, and `open_gate` in
`scan.rs`, the only way `run_scan` builds the gate, fails with the
gap's message before any inspector runs. Never relax this to "withhold
below the gap": a hard link or bind mount elsewhere of a file the
inventory never listed would read as ordinary. In a mock, register a
directory link with `with_link` and the target directory's listing; the
build lists the resolved path, so no listing is needed at the link's
own path. A raw name is `with_raw_dir_entry` (a regular file) or
`with_raw_subdir` (a directory), both with metadata; on disk only Linux
can create one (macOS refuses it with `EILSEQ`), so on-disk raw-name
tests are `#[cfg(target_os = "linux")]`, and `screen_test.rs`'s
`RootedHost` maps a temp directory to `/`. Check Linux-only code
compiles with `cargo clippy --target x86_64-unknown-linux-musl`.

## Unmanaged payloads are screened by content

The bundler ships binary unmanaged files byte for byte, and text
redaction leaves delimiter-only key markers alone (see "Unmanaged text
is redacted or withheld before it ships" below), so the walk calls
`screen_payload`, not
`screen`: path, alias and inode, with a `CarriableAlias` answered as
that member `Withheld`, then
`payload_credential` over one streaming read of the whole file
(`open_read`, `PAYLOAD_READ_CHUNK` at a time; memory is that buffer,
one PEM label and counters that saturate, with no length cutoff). A
keytab header wins. Otherwise `PemKeyFinder` recognizes a PEM private
key by its structure, with two readers over every byte:

- `BeginScan` finds every `BEGIN` marker whose label ends with
  `PRIVATE KEY` or is OpenPGP secret key armor (`PGP PRIVATE KEY BLOCK`,
  `PGP SECRET KEY BLOCK`; `KeyArmor`), on the raw bytes, whatever the
  body reader is doing.
  Each one starts a fresh `KeyBody`, so an earlier quoted marker and any
  padding after it cannot hide a later key.
- `KeyBody` decodes escapes (`\n`, `\r`, `\t`, `\f`, `\v`, `\/`,
  quotes, `\uXXXX`, backslash runs), treats every byte at or below
  space other than a line end as whitespace (OpenSSL strips trailing
  VT, FF and NUL), and reads lines: a lead (whitespace, one quote, `#`),
  then base64 or, before any key line, an RFC 1421 header (in an
  OpenPGP block an armor header, whose value is any text to the line's
  end: `Comment:` holds user ids and URLs), then whitespace and after a
  closing quote one `,`, `+` or `;`. A quote
  after that starts the next line (JSON arrays, Python concatenation).
  Any other byte ends the body; a dash may start `EndRead`, the `END`
  marker, which ends it too.

The verdict is key material: lines that are one base64 run count their
characters, and one run of 64 counts anywhere (lines joined by spaces,
or not at all). Lines of several words and text on the marker's own
line count for nothing. A body holding `KEY_MATERIAL_MIN` (64) is a key
however it ends, cut off included. One a private-key `END` marker
closes is a key from `CLOSED_KEY_MATERIAL_MIN` (12), the last run
before the marker counted too: the smallest whole key is SEC1 as
OpenSSL 1.0.2 writes it with neither curve parameters nor public key
and the private key unpadded, 8 bytes for a one-byte private key (an
11-byte one is 24 characters; secp112r1 padded to the curve is 28,
`openssl ec -no_public` writes 40 there, 60 for P-224). Under 64 only
the `END` marker tells a key from a template, so never raise the
closed minimum back or drop either one: delimiter-only text, templates
and prose hold at most 3 characters between markers. A test key needs
64 base64 characters of key lines, or 12 and its `END` line. Never bring
back an allowlist of body bytes or a body length limit: the first let
neighbouring JSON count as a body and the second let padding and
whitespace reset it. Never reintroduce a verdict from part of a file
either: a prefix rule missed late and embedded keys and withheld large
CRLs and indented JSON. What the PEM reader does not read (keys with
whitespace inside every line, other line prefixes such as `> `, other
line-break encodings, UTF-16, compression) ships as an ordinary payload;
the spec's § 4.6 lists them.

DER and PKCS#12 are read by structure, not name (`der_credential`), from
the payload's first `DER_HEAD_MAX` bytes (16 KiB), judged once that much
is read or at the end, after the keytab header and before the PEM
verdict. Every recognized structure is identified by its outer SEQUENCE
header and the first elements inside it, so the prefix is enough; a DER
structure embedded later in a file (zip, gzip, ELF) is not looked for.
The rules:

- PKCS#8: SEQUENCE { INTEGER 0 or 1, SEQUENCE { OID, ... }, OCTET
  STRING, ... }.
- Encrypted PKCS#8: SEQUENCE { SEQUENCE { OID under PKCS#5
  `1.2.840.113549.1.5` or PKCS#12 PBE `1.2.840.113549.1.12.1`, ... },
  OCTET STRING } and nothing after.
- PKCS#1 RSA: SEQUENCE { version, eight more INTEGERs, optional
  `otherPrimeInfos` SEQUENCE { SEQUENCE { INTEGER, ... }, ... } } and
  nothing after; version 1 is multi-prime (RFC 8017 A.1.2) and requires
  `otherPrimeInfos`, as OpenSSL does.
- Traditional DSA (`openssl pkey -traditional`): SEQUENCE { version,
  p, q, g, y, x } and nothing after, where the INTEGER lengths are a DSA
  key's: p at least 64 bytes (512 bits), q at least 20 bytes and shorter
  than p, g and y no longer than p, x no longer than q. Six INTEGERs from
  another schema that fit those sizes are still withheld; that fails
  toward keeping a file out.
- SEC1 EC: SEQUENCE { version, OCTET STRING, optional `[0]`, optional
  `[1]` } and nothing after.
- PKCS#12 PFX: SEQUENCE { INTEGER, SEQUENCE { `pkcs7-data` or
  `pkcs7-signedData` OID, ... } } (Java and Windows write indefinite
  lengths). Member `Pkcs12Archive`,
  withheld whatever it holds, truststores included, because an encrypted
  archive hides its entries (Mark Russell, 2026-11-25); its step
  `SupplyPkcs12Archive` says so on every surface.

Java and PuTTY keystores are read from the same prefix by
`keystore_credential`, after `der_credential`, and NSS key databases
from the whole file, all by content and never by file name:

- Java JKS (`FE ED FE ED`) or JCEKS (`CE CE CE CE`), then a big-endian
  version 1 or 2. Member `JavaKeystore`, withheld whatever it holds, a
  truststore of certificates only included: telling a truststore from a
  keystore means walking every entry (the first entry's tag does not
  decide it, and the entries can run past 16 KiB). Its step
  `SupplyJavaKeystore` says so, as `SupplyPkcs12Archive` does, instead of
  the private key's "re-issue the key", which is wrong for a truststore.
  PuTTY keys and NSS key databases hold private keys and stay
  `PrivateKeyFile`. A Mach-O magic (`FE ED FA CF`) and a
  JKS magic with another version are not keystores. BKS, UBER and other
  provider formats are not recognized; PKCS#12, the JDK's default since
  9, is `der_credential`'s.
- PuTTY `.ppk`: the file opens `PuTTY-User-Key-File-`, one or more
  digits and a colon. The prefix elsewhere in a file (prose) is not a key.
- NSS key database, SQLite (`key4.db`): the `SQLite format 3\0` header
  and, anywhere in the file, the schema record of the `nssPrivate`
  table, whose `type` and `name` fields SQLite stores side by side as
  `tablenssPrivate`, searched in UTF-8, UTF-16LE and UTF-16BE. Page 1 is
  the schema's root, not a promise that the record is in the first
  16 KiB: with 32 KiB pages it sat at byte 31296, and a small page size
  spreads the schema over several pages. The record is searched for
  rather than the `CREATE TABLE` text because a table leaf keeps at
  least `((U - 12) * 32 / 255) - 23` bytes of a record on its page, `U`
  being the page size less the reserved bytes, while the statement can
  run onto an overflow page. The two fields end by byte 29 in UTF-8 and
  byte 44 in UTF-16 at most (a record header of up to 14 bytes). UTF-8
  always fits, `U` being at least 480; UTF-16 on 512-byte pages may not:
  with 32 reserved bytes only 35 stay, and a rebuilt `key4.db` holds no
  marker at all. `sqlite_schema_record_may_split` reads the header's
  page size, reserved bytes and encoding and withholds such a file, and
  one with a header cut short, without the search. NSS never writes
  UTF-16 or reserved bytes, so this is not worth a b-tree parser. The certificate database (`cert9.db`) has only
  `nssPublic`; any other SQLite file, one that holds the word
  `nssPrivate` as data included, is not a credential either.
- SQLite companion files (`-wal`, `-shm`, `-journal`): `screen_payload`
  withholds `<db>-wal`, `<db>-shm` and `<db>-journal` as `<db>` is
  withheld, and an unreadable `<db>` leaves its companion unchecked, an
  error. A write-ahead log opens with its own magic (`37 7f 06 82` or
  `83`), not the database header, and holds whole pages written since
  the last checkpoint: a real `key4.db-wal` held the one `nssPrivate` row
  its `key4.db` did not, and no detector reads the log by its bytes. A
  rollback journal (magic `d9 d5 05 f9 20 a1 63 d7`, or a zeroed header
  under `journal_mode=PERSIST`) holds the original pages a transaction
  replaces, key pages included. The name decides only together with the
  database, so an ordinary `app.db-wal` or a `cert9.db-wal` ships. When
  `<db>` is missing, a `key4.db-wal`, `key4.db-shm` or `key4.db-journal`
  is withheld by its name (`NSS_SQLITE_KEY_DATABASE_NAMES`), and any
  other companion is judged by its own bytes, so a key log renamed on
  its own still ships (Mark Russell, 2026-12-14). Do not try to read WAL
  or journal pages as a database: neither has the header the detector
  needs. `key3.db` is Berkeley DB and has no SQLite companions.
- NSS legacy key database, Berkeley DB 1.85 hash (`key3.db`): the hash
  magic `0x061561` at offset 0 in either byte order and, anywhere in the
  file, a `global-salt` or `password-check` record or the PKCS#12 OID
  arc `2a 86 48 86 f7 0d 01 0c` that opens each encrypted key entry.
  Where the records land depends on the hash of every key: a real
  40-key database had its password records at byte 24491, and a check of
  the first 16 KiB shipped it. `cert8.db` and `secmod.db` share the
  magic and hold none of these.

`payload_credential` reads every payload to its end anyway, so the NSS
search (`NssKeyScan`) costs no extra read: it decides the format and
an SQLite file's layout from the first 100 bytes, the SQLite header's
length, searches only an SQLite or dbm file, and keeps the last bytes
of each read so a record split across two reads is found.
No bounded read decides an NSS file, so there is no undecided case to
fail open on.

Each is a `PrivateKeyFile`, so no new member and no schema bump: the
member's step (re-issue the key or deliver it at deploy time) is what
the operator does for each. The fixtures in
`crates/core/testdata/keystores/` are keytool, certutil and puttygen
output from a scratch host, plus SQLite files rebuilt in other page sizes
and encodings; their README says how each was made. Test the Java and
PuTTY formats in `keystores_are_found_by_their_first_bytes`, NSS in
`nss_key_databases_are_found_wherever_their_records_sit`, the `/etc`
route in `keystores_anywhere_are_refused_by_their_first_bytes` and both
exports in the DER export test below.

A key's version is not checked against the value its standard writes,
because OpenSSL does not check it: it reads a traditional key's version
into an int32 and looks only for multi-prime RSA's 1, and a PFX's as any
INTEGER. So "version" above is any INTEGER of zero to `KEY_VERSION_MAX`
(4) content octets, the empty `02 00` included, which OpenSSL 3.5 and 4.1
import as version 0, and a PFX's first element is any INTEGER; the rest
of each structure identifies it. The DSA sizes, the RSA INTEGER count
and "nothing after", the SEC1 OCTET STRING and the PFX ContentInfo OID
keep look-alikes out. PKCS#8 versions stay 0 and 1, which OpenSSL checks;
it imports neither an empty PKCS#8 version nor an empty PFX one.

"Nothing after" holds as far as the prefix shows. Once the elements
that identify a structure are read, what follows is opaque content
OpenSSL reads whatever its length, and BER lets a writer pad it with
empty segments of a constructed OCTET STRING: a PKCS#8 key's
AlgorithmIdentifier parameters (explicit curve parameters), an encrypted
PKCS#8's PBES2 salt and IV and its encrypted data, a SEC1 private key and
its `[0]` and `[1]`, a PKCS#12 authSafe. `Contents::next_tail` reads such
an element and returns `Tail::Cut` where the prefix ends inside its header
or before its end, and the structure is judged on what was read;
`Contents::ends` is `done`, or the prefix ending before the next header
or end-of-contents is whole. `der_header` and `element_end` report why
they stopped (`Unread::Cut` against `Unread::Invalid`), so only the end
of the bytes read, never malformed bytes, counts as cut. A whole file
that ends early is judged the same way, which fails toward withholding.

A certificate, CRL or `SubjectPublicKeyInfo` opens with SEQUENCE {
SEQUENCE ... } whose inner first element is not an OID, or puts a BIT
STRING after the AlgorithmIdentifier, so none matches.

The reader takes every BER spelling OpenSSL imports, because a key
OpenSSL loads is a key whatever its encoding: indefinite lengths at any
level it reads (outer SEQUENCE, AlgorithmIdentifier, `otherPrimeInfos`,
SEC1's `[0]` and `[1]`), a constructed OCTET STRING (`0x24`) wherever an
OCTET STRING is read, long-form lengths with leading zero octets
(`30 85 00 00 00 04 14`), and tag numbers under 31 written in the
multi-byte form, with or without leading `0x80` octets (`3f 10` and
`3f 80 10` are SEQUENCE, `1f 02` is INTEGER), in any class. `der_tag`
normalizes the tag; `der_header` bounds a length by its value with
checked arithmetic, never by how many octets spell it, and takes an
indefinite length on a constructed tag only. To step over an indefinite
element, `element_end` walks to its end-of-contents octets inside the
prefix with a depth counter: no stack, no recursion, at least two bytes
forward a step. It reads only headers and the small INTEGER and OID
values and never allocates from a declared length; a cut-off key whose
identifying headers were read is still a key. `Pkcs12Archive` and `JavaKeystore` are the members in
`MachineStateMember::BY_CONTENT_ONLY`: no path rule names either, and
`every_member_is_the_target_of_a_rule` exempts exactly that list. The
fixtures are in `crates/core/testdata/der-credentials/`, generated with
OpenSSL as its README records; tests reference them by literal
`include_bytes!` paths, since the docs-only path check refuses an
`include_bytes!(concat!(...))`. Test the classes in
`der_keys_and_pkcs12_archives_are_found_by_structure`, the BER spellings
and the DSA and multi-prime keys in
`ber_spellings_and_more_key_kinds_are_found` (every positive also passes
the gate's two-byte sniff, and `der_reader_is_total` checks that for
random input), padded final fields in
`a_final_field_ending_past_the_prefix_is_read_by_its_header`, version
values in `nonstandard_versions_are_read_by_the_rest_of_the_structure`,
the gate in
`screen_test.rs`, the `/etc` route in
`der_keys_and_pkcs12_archives_anywhere_are_refused_like_pem_keys` and
both exports, raw and redacted, in
`der_keys_and_pkcs12_archives_are_withheld_like_pem_keys`. A file the check cannot read stays an
item. `bundle_unmanaged_files` lives in `pipeline::render::unmanaged`,
takes the snapshot and the host root (`/` in `run_scan`, a tempdir in
tests), asks `screen_payload` again for every included regular file
before copying any, and fails on a withheld answer or a read error; it
never skips a file unrecorded, since an unrecorded skip leaves a `COPY`
with no source. It then screens the bytes it writes, so a file that
gained a key after the first check fails the bundle too. Test the whole
route with
`unmanaged_credentials_are_withheld_on_both_export_paths`: write each
payload both to the `SysctlHost` and to a host-root tempdir. Test the
recognizer's classes in `machine_state.rs`'s table and property tests
(`pem_properties`, `openpgp_secret_key_armor_is_a_private_key`), not
single inputs. The whole-file check (`is_whole_file_private_key`) and the
redaction pattern read the same labels; `PGP PUBLIC KEY BLOCK` is a
companion there, so a public block beside a secret one is still a key
file, and a public block alone is not.

### A withheld unmanaged file leaves every other section

The gate's `read_file` refuses only a file that is a key as a whole, while
the walk withholds a file with a key anywhere in it, so a `.env`, compose
file, quadlet or drop-in below an unmanaged root can be both a row with text
and a withheld path, which `validate` refuses.
`redaction::engine::drop_rows_of_withheld_files` drops every row whose
`destination()` is a withheld path, as the fleet merge does, with the
findings and hints about it. It must run after the size prompt: answering
"no" drops the unmanaged section, and then the row, redacted unless the scan
is raw, is the only record of the file. A row that stages no file
(`NonRpmItem`, a program found by its path) is kept, so it must not
serialize an empty `content`, which `validate` reads as file text. Test:
`a_private_key_in_a_file_another_collector_holds_does_not_end_the_scan`.

## Unmanaged text is redacted or withheld before it ships

`bundle_unmanaged_files` runs before `render_all` and mutates the
snapshot, so the snapshot JSON, the audit report and `secrets-review.md`
describe the copies in `unmanaged/`. Each regular file is opened once,
through the gate (`open_payload`), and every byte written is screened by
`payload_credential` as written, a streamed file through `TeeReader`, so
nothing ships that the key check did not read; there is no `fs::copy`.
A FIFO, socket or device never becomes an item: the walk leaves it out
and one warning names it. A file that is gone, or became one of these or
a link, by the time it is copied is withheld (`ChangedSinceScan`) and the
scan goes on. A raw snapshot gets a warning for it instead of a finding,
because `record_late_findings` would set its state to redacted.
Under `--no-redaction` (`redaction_state` `Raw`) the file streams
through as read. Otherwise:

- A payload is classified by encoding, never by a NUL byte alone. UTF-8
  is text whatever bytes it holds, NUL included. Binary is not UTF-8,
  holds a NUL, and opens with no UTF-16 or UTF-32 byte-order mark
  (`is_binary`); it ships byte for byte. ELF, gzip and image files fail
  UTF-8 within their first bytes. An oversized file is classified while
  it streams (`Utf8Stream` in `TeeReader`, which carries a character
  split between chunks).
- Text that is neither, or over `PAYLOAD_REDACTION_LIMIT` (8 MiB), is
  not written: the item records `PayloadRedaction::Withheld`
  (`UncheckedPayload`), an `Excluded` finding names it in
  `secrets-review.md`, and `unmanaged_file_withheld` (configtree) is the
  one decision the Containerfile, `staged_writes`, refine's extraction
  and its row (`WithheldWhy::UncheckedPayload`) ask. An oversized file is
  streamed, screened, then removed unless it is binary.
- A file the snapshot also holds (an `.env` in `env-files`, a compose
  file's `raw_content`; `twins_by_key`) ships that copy, the text
  `redact` already made, and its findings stand. `is_redacted_copy_of`
  first runs `redact`'s own pass for that field (`redact_snapshot_text`,
  which `redact` itself calls) over the bytes read and compares,
  placeholder numbers aside; a file that changed since the scan is
  withheld (`ChangedSinceScan`), and one that is not UTF-8 is withheld,
  never shipped as binary. Never redact a twin afresh and write it back:
  a second pass with another order can recover what the first removed.
  `redact_snapshot_text` itself finds every edit in the original text:
  the patterns (`pattern_edits`), the URL credential maskers, and for a
  compose file `scrub_compose_secrets` run per line (`compose_scrub_edits`),
  applied once by `apply_payload_edits`. A compose rewrite run first
  removed a key's `BEGIN` marker and left its body.
- Other text goes through `redaction::engine::redact_payload` with its
  path. Every match is found in the original text before anything is
  replaced: the patterns (`payload_matches`) and, outside compose files,
  the URL credential maskers, read off each original line as an edit
  (`line_edit`). `apply_payload_edits` applies them once; overlapping
  edits become one edit over all their bytes, replaced by the pattern
  token. A compose file by name then takes `scrub_compose_secrets` over
  that result. Never mask first and match after: a masker that replaces
  `-----BEGIN` hides the key body from every key matcher.
  `payload_matches` leaves certificates out and narrows a private-key
  block to the text between its markers, dropped only when that holds
  under `CLOSED_KEY_MATERIAL_MIN` base64 characters counted anywhere; a
  `BEGIN` marker nothing closes has its following body replaced too.
  Left-out patterns are dropped before overlaps resolve, and findings and
  replacements come from that one match set, so markers never hide a
  credential between them.

Refine's `is_sensitive` reads `payload_redaction`. Tokens in a payload
only the bundle holds are numbered per file. Test the routes with
`unmanaged_credentials_ship_redacted_on_both_export_paths`,
`unmanaged_reproducers_never_ship_a_credential`,
`nul_bytes_and_masked_key_markers_never_ship_a_credential` and
`snapshot_twins_match_secrets_on_the_original_text`.

Not covered, and caught only by review: a file-opening route not on the
lint list (a new dependency, a `libc` call) and a command whose output is a
file's bytes. `no_command_prints_an_etc_file` checks today's command names.

## The config inspector admits through one function

`ConfigCollector::admit` (`config/collector.rs`) is the only way a file
enters `config.files` or `config.withheld`: screen both spellings, then
`admit::readable`, then the read, then the class. Every branch (rpm -Va,
`%ghost`, the walk, orphans, ostree, authselect) calls it, and
`admit_advisory` for entries with no content, which never records a member
path as an advisory. `locate` and `readable` let a member through on
purpose so the gate records it as a row under the alias spelling.

rpm's copy of a member (`/etc/chrony.keys.rpmsave`, `/etc/hostname.rpmnew`)
holds the member's content under a name no rule matches, so the gate
screens a copy by its base name (`rpm_backup_base`), on the path and on
the path a link resolves to: a withheld member's copy is withheld as the
member, a carriable member's is `CarriableAlias`. `classify_path` itself
does not strip the suffix, so validation and the render guard still
match exact rule paths; a copy reaches neither from a scan, since the
gate refuses it first. Test: `the_gate_screens_rpm_copies_as_the_file_they_copy`.

## Validation at every load and write

`machine_state::validate` runs in `InspectionSnapshot::load`, in
`to_validated_json` (the only snapshot writer: both render paths,
`--inspect-only`, `aggregate --json-only`) and on refine resume. It walks
the serialized value, so a new field is covered with no list to update:
no string outside `subscription` is a credential, and no object with a
string `path` beside `content` or `raw_content` sits at a class path. The
walker recognizes a class row with `machine_state::is_class_disposition`,
which reads the row's serialized `disposition` through the `Disposition`
deserializer: a decided row with a `machine_state` or
`machine_state_varies` reason, or a row locked as `machine_identity`. It
recognizes exactly what the serializer writes, so a renamed key fails
`class_recognizer_matches_serializer_output`
(`crates/core/tests/machine_state_validate_test.rs`) instead of passing
every snapshot; never test the wire string by hand. At a carriable path a
`config.files` row must be one of those three forms naming that path's
member: any other disposition there, a lock with another reason included,
is refused. A failure is reported, never repaired. A test that builds a snapshot in
process with an ordinary entry at a class path now fails to render; use
`staged_writes` or `render_containerfile` to test the guard, and expect
`render_all` to refuse.

## Fleet

`ClassPaths::from_hosts` is built from rows before any section merges,
and splits the class paths in two (spec § 6.9):

- **Carried.** A carriable rule's own path where every observation on
  every host, in any section, is that member's own entry or that member's
  `config.withheld` row (a failed read), with at least one entry. The
  generic merge keeps it with its content, its variants and their hosts.
  A failed read keeps no row: `merge_config_sections` lists its host in
  `AggregatePrevalence::unread_hosts` and adds it to `aggregate_hosts`, so
  the host is present and `ItemTally` counts it for `content_not_read`.
  A path where every read failed has no entry and stays withheld.
- **Withheld.** Every other class path: an alias, an inode twin, the
  member's path withheld under another member, or held in another section
  (an unmanaged withheld row, a drop-in) on any host. `ClassPaths::contains`
  answers for these only; `merge_items` and the contribution recorder drop
  every observation at them, and the config ones merge into one
  `WithheldConfigEntry`. A config withheld row counts only the hosts that
  hold the path in `config`.

`decide_fleet` decides carried paths by path and variant count, never from
a host's row, with the pure rules `fleet_machine_identity` (step 3) and
`fleet_machine_state` (step 4) in `core/defaults/rules.rs`. A member that
names the machine (`CarriableMember::names_machine`: hostname, iSCSI,
salt, NVMe, IPA) with more than one content is `Locked { machine_identity }`
on every variant; one content is `machine_state`, and a configuration
member with more than one is `machine_state_varies`. Both decided reasons
are written `edited: false` on every row: no host's include or edit
includes one (decision 44). `Contribution::Final` still carries the row's
include and edit, so `included_on` and `edited_on` count them.
`Disposition::level(true)` puts `machine_state` on a member that names the
machine at `warn`; a single host keeps the member's own level.

`machine_state::validate` checks a fleet's carried rows: every file row at
the path is a class row in `config` (one per variant), all locked or none,
one disposition kind, reason and member, and at most one included, the
selected variant. `check_locks` refuses a path locked at some variants
(`MixedLockAtPath`), unlocked differing identity variants
(`IdentityVariantsUnlocked`), and an identity lock the rule does not give
(one variant, a configuration member, a single host). It counts host
variants only, the rows the merge wrote (`aggregate` is `Some`): an
`EditVariant` adds a row with `aggregate: None` and keeps the host's, so
counting every captured row would read an edit of a shared hostname as
hosts that differ and refuse resume and export. `class_rows` gives
one row per path, so counts and notices name a path once whatever its
variants. Reports, notices and warnings hold no member content; a fleet
export's `aggregate/variants/` store does, in the aggregate tarball and a
refined export of it alike, as the snapshot does.

## Notices

`pipeline::render::machine_state` builds every surface from the snapshot:
`provisioning_steps` (owed steps of rows not overridden, deduplicated, in
`ProvisioningStep` order), the Containerfile `Provisioning` section, the
`## Provisioning steps` Markdown (audit report and scan README), the audit
`Machine state` table, both again in the HTML report's Configuration Files
section (`provisioning_report` and `table_rows` hold the facts, and each
report only its markup), and `export_notices` for stderr and
`x-export-warnings`. All text is enum-owned or a path; nothing quotes file
content. Nothing is written when no step is owed.

A notice can depend on the release: `notice` takes the `BaseRelease` of
the base the Containerfile builds on, built once per snapshot by
`base_release` from `target_image`, so `--base-image` decides it and every
surface and refine's view agree. Read the target, never `os_release`: a
RHEL 9 host scanned with a RHEL 10 base renders a RHEL 10 Containerfile.
`BaseRelease::of_image` reads only the repository and requires all of it
to equal `rhel9/rhel-bootc` or `rhel10/rhel-bootc` (any registry or a
short name, tag or digest). The first component is the registry only when
it holds a `.` or `:` or is `localhost`, so a nested path such as
`registry.example/team/rhel10/rhel-bootc` is another repository; matching
just the last two components read that derived image as RHEL 10 and
dropped the step. Anything else is `Unmeasured`. Only `NvmeHostId` uses it today:
owed (`RegenerateNvmeHostId`) on a RHEL 9 base or an unmeasured one,
because the RHEL 9 base bakes one id into every machine, and automatic
(`FirmwareUuid`) on RHEL 10.

The NVMe step also covers early boot. The image's initramfs carries the
base's two files, so an NVMe-oF connection made from the initramfs would
still use the shared id after provisioning rewrites `/etc/nvme`. In dracut
057's `95nvmf`, `parse-nvmf-boot-connections.sh` writes
`rd.nvmf.hostnqn=` and `rd.nvmf.hostid=` over those files, and
`getcmdline` puts `/proc/cmdline` after the initramfs's own
`/etc/cmdline.d`, with `dracut-getarg` taking the last occurrence. So a
per-machine kernel argument at install (`bootc install to-disk --karg`)
wins. The initramfs ships in the image, so regenerating it per machine is
not the route. This is from source; no NVMe-oF boot was measured.

The one-line export warning uses `ProvisioningStep::leading`, spelled out
per step. It used to cut `short` at ` (`, which dropped the NVMe `hostid`
write. Measured in
[real-host-validation-runs](real-host-validation-runs.md#measured-2026-11-28-nvme-and-iscsi-ids-on-a-booted-rhel-9-host).
An unmeasured base owes the step, since writing a machine's own id is safe
whatever the base does.

## Refine

The view's `machine_state` rows are the only place class rows appear; they
leave `config_files`, so stats and bulk controls never reach them.
`item_id` is present exactly when the row can be overridden. `SetInclude`
on a withheld config or unmanaged path, and `EditVariant` holding a
credential, return `RefineError::NotCarriable` (422, `not carried:`).
`SetInclude` on a carriable row that already holds the value returns
`NoopTarget` (422, `nothing to change:`), checked in `apply` before the
generic idempotency shortcut, which would answer 200. The HTTP contract is
pinned in `crates/web/tests/machine_state_api_test.rs`.

A row that holds content sends its `disposition` (decided, with its
`machine_state` reason) and its `advisories`, and its `override` is that
disposition's level; a withheld row sends neither and is `never`
([web-disposition-contract](web-disposition-contract.md)). The UI reads
whether a row is in the image through `rowIncluded`.

The UI (`MachineStateGroup.tsx`) takes a row's control from `override`
alone, never from its path, member or reason: `never` shows the text
"Not carried" and no control, `plain` an include switch, `warn` the same
switch, whose include waits on a confirm dialog, and `locked` the lock
with its reason and no switch. The default `httpd` certificate is no
class row: both views send `default_certificate_left_out`, read from the
scan warning's code, and the block says it above the collapsed rows, outside
the toggle's counts, and on its own when there are no rows. The block sits at the foot of
Configuration in both modes; on a fleet a withheld row is `never`, a
carried one is at its disposition's fleet level, and an identity lock is
`locked`, its hosts' values behind a read-only disclosure; the fleet
fields and the confirmation's host lists are in
[web-disposition-contract](web-disposition-contract.md). Single-host
Configuration renders one tree in every state: the heading, the section
search and the block keep their places, and an empty state ("all
excluded", "no match") replaces only the decision list. A separate tree
for an empty state drops the search while its query still filters the
block, and remounts the block, which collapses it. A row's item id is
`machine-state:<path>`: it is the GlobalSearch id, the `ServiceSection`
`required_config` link's reveal target and its `href` hash (MainContent
passes the one `configItemId` function to both), the pending-guard key
for include and exclude, and the `useItemFailures` key. Its `<li>`
carries `data-testid="machine-state-row-<path>"` and `tabIndex={-1}`;
reveal finds it by that exact string and focuses the row's button, or
the `<li>` when it has none: `App.tsx` on a single host,
`revealMachineStateRow` from `AggregateApp` on a fleet, which clears its
reveal once the row has focus so the same pick works again, and keeps
the section-change focus off the first ordinary row meanwhile. The
Export dialog's machine-state link ("See all N machine-state files in
Configuration Files", shown once the notice's details are expanded)
clears the section query
first (`AppShell` bumps `filterClearCounter`), since Configuration may
already be the active section. A 422 `not carried:` or `nothing to
change:` is shown on the row as an `info` statement; `nothing to
change:` means the view was stale, so the row also refetches it.
Anything else shows as "not saved", and the row keeps the server's
state. The UI fixtures are the recorded `machine-state`,
`machine-state-included`, `machine-state-configs-excluded` and
`machine-state-unit` sessions in `system_tuning_fixtures_test.rs` (the
last scans a unit host whose `tls-proxy@web.service` requires a private
key path), and for a fleet the `machine-state` preset in
`e2e_fixtures_test.rs` (an unread copy, an absent host, a locked
hostname, a differing `syspurpose.json`); record any new case there,
never by hand. The export dialog
lists `machine_state_steps` and drops the `machine_state_notices` entries
after download
([refine-export-warnings-header](refine-export-warnings-header.md)).
