# SELinux Mode and Policy: Teach the Mode, Carry the Policy, Read the Base

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-05 |
| Status | Proposed. The decisions in § 4.1 are Mark Russell's (2026-12-04 and 2026-12-05). Each item in § 4.2 is proposed, for Mark to confirm; items marked *writer's call* were not put to him in the brainstorm. |
| Release | 0.9.1-beta.1 (the tag waits on this spec, 2026-12-05). |
| Scope | What the scan records about the SELinux mode a host boots with; the base image's SELinux configuration and local policy store, read from the baseline container; carrying hand-built policy modules and permissive domains; reading port labels from the policy store; what the Containerfile writes for the mode and the local policy; which SELinux kernel arguments the kargs.d file carries; the fleet rule for mode. |
| Out of scope | The `--in-place` scan mode (§ 12.2 records an input). Booleans, file contexts and ports beyond what changes here: the one-`RUN` grouping and the install-line rule are the Containerfile simplification spec's (§ 2 below). The refine UI. |
| Backlog items | § 10 lists the seven read for this spec and what it does to each. |
| Inputs | `2026-12-05-containerfile-simplification.md` in this directory (approved at `ebe2bc03`; "the approved spec" below). The 2026-12-05 measurements of the RHEL bootc bases' SELinux local store and of plain `semanage` lines on them. The 2026-12-05 source reading of SELinux mode on bootc (bootc `fb3813d`, ostree `91a4ea8`, bootc PR #2586 at `3bfd5e3`). Facts this spec needs are restated where used. |
| Verified | Code read at inspectah `ebe2bc03` (2026-12-05); the symbol name is the identifier. The before excerpts are the gate B RHEL 10.2 single-host export and the stock no-drift scan of the same day (rendered at `0c3488ac`, 2026-12-04). Measured 2026-12-05 with `podman run --network none`: the local store of `rhel9/rhel-bootc:9.8`, `rhel9/rhel-bootc:latest` (9.9) and `rhel10/rhel-bootc:latest` (10.3) (§ 3); plain `semanage` `-a` lines on 10.3 (policycoreutils 3.11-1) and on 9.8 and 9.9 after installing `policycoreutils-python-utils` from the public UBI 9 repositories (3.6-9) (§ 3); how `semanage permissive -a` stores a domain, and `semodule -i` of a one-line permissive CIL on 9.8. Read from source, not run: everything § 3 says about labeling, `selinux=0`, `/.autorelabel` and kernel-argument precedence. Nothing was built with `podman build` and nothing was booted; § 9.3 names those checks. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Intent

inspectah teaches the SELinux mode rather than carrying it, and carries the local policy the way an admin would write it by hand. A host that ran enforcing gets nothing about mode. A host that ran permissive or disabled gets an image that boots permissive, with a comment that says why, how to find the denials, and how to get back to enforcing (decisions 1 to 4). The policy an admin built on the host, booleans, file contexts, ports, hand-built modules and permissive domains, reaches the image as plain lines in one `RUN`, minus what the base already has (decisions 5 to 7).

What makes that possible is the approved spec's method: the scan already starts a container from the base, so it reads the base's SELinux store there too, and the render decides once what to write. `selinux/apply-file-contexts.sh` goes. The two cases a plain line gets silently wrong are decided at render and written as a comment instead of the line (decision 6).

## 2. Relation to the Containerfile simplification spec

This spec lands in the same release and the same schema change (§ 6.4). It takes over from the approved spec where the two overlap:

| Approved spec | Here |
|---|---|
| Decision 12, § 14.2: SELinux mode is a separate brainstorm | This spec |
| Proposal L and the script half of § 7.7: rewrite `apply-file-contexts.sh` for readability | Withdrawn. The script is removed, not rewritten (decision 6) |
| § 14.4: gather the base's local store so the script becomes plain lines | Done here (§ 6) |
| § 7.7 first bullet, one `setsebool -P` for all booleans, one policy `RUN`, the install-line rule; decision 4 | Kept unchanged (decision 8) |
| § 7.8 and § 7.10 counts: 16 `COPY`, 28 layers, two build-context scripts | 15 `COPY` and 27 layers on gate B, one script (§ 7.5) |
| § 6.2 row 3: `baseline.paths` feeds "the `/var`-linked top-level directories the SELinux script needs" | It feeds the render's `/srv` equivalence decision instead (§ 7.3) |
| § 8 `render/selinux.rs` row: "the script generator is rewritten" | The generator, `FCONTEXT_SCRIPT` and its header go |
| § 11.1 SELinux row and § 11.2 `apply-file-contexts.sh` row | Replaced by § 9 |
| Proposal F: base facts are all or nothing | Extended to the base's SELinux facts (§ 6.2) |

## 3. Constraints

- **Store location.** On all three bases the local store is `/etc/selinux/targeted/active/` (`store-root=/etc/selinux` in `semanage.conf`); `/var/lib/selinux` does not exist. On a package-mode host it is `/var/lib/selinux/targeted/active/` (`process-docs/skills/selinux-policy-store.md`).
- **What the bases already hold** (measured 2026-12-05): `booleans.local` with `virt_use_nfs=1` and `virt_sandbox_use_all_caps=1` on 9.8, 9.9 and 10.3, set by `container-selinux`'s `%post`; no `file_contexts.local`, `file_contexts.subs` or `ports.local` content; no permissive domain; at priority 400, nothing on RHEL 9 and only the generated `extra_varrun` on 10.3. No `/var/srv` line in `file_contexts.subs_dist` on any of them. `SELINUX=enforcing`, `SELINUXTYPE=targeted` on all three.
- **Plain `semanage ... -a` is safe on RHEL 9 and 10, with two exceptions** (measured 2026-12-05 on 10.3 with policycoreutils 3.11-1, and on 9.8 and 9.9 with 3.6-9): an existing key, policy-defined or local, for a label rule, an equivalence or a port is "already defined, modifying instead", exit 0. A missing type, port type or boolean fails loudly. The exceptions are silent: **(1)** `-a -e /srv /var/srv` when `/var/srv` is already equivalent to something else replaces that mapping with exit 0; **(2)** a label rule whose spec is exactly an equivalence subject, or `subject(/.*)?`, is stored with exit 0 and never applies (`matchpathcon` keeps the old type). A spec below a subject is refused with exit 1 and a message naming the path to use. On RHEL 9 the `policycoreutils-python-utils` install upgrades `policycoreutils` from 3.6-5 to 3.6-9 on 9.8, so the build runs the newest 3.6 `semanage`, not the base's.
- **A permissive domain is a module.** `semanage permissive -a T` writes `permissive_T` at priority 400, whose whole decompressed CIL is `(typepermissive T)`. A hand-written module with that content under another name is the same rule to the policy; `semanage permissive -l` sorts by name alone. Already permissive: exit 0, no change. Type not in the policy: exit 1.
- **Module files.** `active/modules/<priority>/<name>/cil` is bzip2-compressed by default; `bzip-blocksize=0` in `semanage.conf` stores it plain. libsemanage keeps a `cil` for every module, whatever language it was installed from.
- **Mode and labeling** (source reading, bootc `fb3813d`, ostree `91a4ea8`): ostree loads the image's policy when the image's `/etc/selinux/config` says `enforcing` or `permissive`, and bootc labels the derived layers from it on import. Permissive and enforcing label identically. An image whose config says `disabled` has no policy for ostree, so its derived layers are committed unlabeled, and a host cannot relabel `/usr`. `/etc/selinux/config` is `%config(noreplace)` and flows through the `/etc` three-way merge; a host that edited it keeps its own copy whole.
- **Kernel arguments.** `selinux=0` disables SELinux whatever the config says; `enforcing=0` or `enforcing=1` overrides the config's mode at policy load (recalled, libselinux `selinux_init_load_policy`). A kargs.d argument is image-tracked and silently overrides a host admin's later edit of the config.
- **Relabeling on these bases** (source reading and image file reads): `/` is a read-only composefs mount, so `touch /.autorelabel` fails; the stock `selinux-autorelabel-mark.service` swallows that failure. bootc has no first-boot `/var` relabel. `restorecon` and `fixfiles` work on `/etc` and `/var`.
- **The `rhc` packaging gap.** `rhc`'s `%post` runs `semanage permissive --add rhcd_t` only when `/var/lib/selinux/targeted` exists. On a package-mode host it does; on a bootc base the store is under `/etc/selinux`, so the 10.3 base, which ships `rhc`, has `rhcd_t` enforcing, and so does any RHEL 9 image that installs `rhc`. A package-mode host with `rhc` has `permissive_rhcd_t`. This is a fact about the package, not something inspectah acts on; carrying the host's permissive domain (decision 5) restores the package-mode behavior.
- **Today's mode field is runtime state, and the README check on it never fires.** `collect_selinux_mode` stores `getenforce`'s output, `Enforcing` on gate B, which `setenforce` changes for one boot. `render/readme.rs` adds `--enforce-container-sigpolicy` when `sel.mode == "enforcing"`, lower case, so it has never printed for a real scan.
- **Today's kargs.d carry would copy `selinux=0` and `enforcing=0`.** Neither is in `KARGS_BOOTLOADER_NAMES` (`render/safety.rs`), so `operator_kargs` passes both into `inspectah-migrated.toml`.

## 4. Decisions

### 4.1 Decided

1. **Teach, don't carry, the mode.** When inspectah must pick a mode for a host that was not enforcing, it picks permissive: "if you have to make a bad decision, make it permissive". Permissive beats enforcing, which breaks things, and disabled (Mark Russell, 2026-12-04).
2. **A host that was not enforcing gets an image that boots permissive**: a live line, not a commented one, with a comment that teaches how to find denials and return to enforcing (Mark Russell, 2026-12-05).
3. **Enforcing is the default on RHEL and Fedora**; the teaching comment says so, rather than "the RHEL default" (Mark Russell, 2026-12-05).
4. **Disabled hosts:** inspectah says plainly that data written while SELinux was off is unlabeled and may need a relabel, and that depending on how long it was off, returning to enforcing may not be practical (Mark Russell, 2026-12-04).
5. **A domain made permissive on the host (`semanage permissive -a`) is carried** as a live `semanage permissive -a <type>` line (Mark Russell, 2026-12-05).
6. **Approach A.** The scan reads the base image's SELinux local store and the render writes plain lines; `selinux/apply-file-contexts.sh` is removed. Settings the base already holds are not rendered. The two silent hazards (§ 3) are decided at render time and written as a comment instead of the line (Mark Russell, 2026-12-05). This supersedes the approved spec's proposal L and the script parts of its § 7.7, and does its § 14.4 follow-up (§ 2).
7. **Hand-built policy modules are carried.** The scan copies each local module's CIL from the host's policy store into the build context, and the Containerfile loads it with `semodule -i`. A module that does not fit the target policy fails the build loudly at that line (Mark Russell, 2026-12-05).
8. **Settled in the approved spec and not reopened:** one `setsebool -P` for all booleans; one policy `RUN`; `policycoreutils-python-utils` on the main install line only when the base lacks `semanage`; scripts admins read are human-readable (its decision 4).
9. **Standing rules:** gather, don't guard (Mark Russell, 2026-12-05). Cut edge cases that keep failing review when the common case stays easy (Mark Russell, 2026-11-29). No backwards-compatibility promise before 1.0: no compat code, the schema version goes up, re-scan (Mark Russell, 2026-11-20).

### 4.2 Proposed, for Mark to confirm

- **A. Record what decides the boot mode**, as an enum, not a string: `SELINUX=` and `SELINUXTYPE=` from `/etc/selinux/config`, `selinux=` and `enforcing=` from `/proc/cmdline`, and `getenforce`. § 6.1.
- **B. The decision follows the mode the host boots with** (config plus kernel arguments, § 6.1's table). A runtime-only difference, such as `setenforce 0` on a host configured enforcing, leaves the image enforcing and is an audit row.
- **C. Mode lines.** An enforcing host gets nothing about mode. A permissive or disabled host gets one `sed` on `SELINUX=` in `/etc/selinux/config`, first in the policy `RUN`, with the teaching comment; disabled adds the relabel paragraph (data under `/var`, `restorecon -RF`, done while permissive, `/.autorelabel` does not work here). The config file rather than a kernel argument, because it is the line a person writes and deleting it is the obvious way back. *Writer's call within C:* the `sed` is written whenever the image's mode differs from the base's `SELINUX=`, so a base that ever ships permissive gets `SELINUX=enforcing` for an enforcing host by the same line.
- **D. Never write `SELINUX=disabled` or `selinux=0` into an image.** A disabled image leaves the derived layers unlabeled and the host cannot repair `/usr` (§ 3).
- **E. The kargs.d file leaves out `selinux=`, `enforcing=` and `autorelabel`.** The mode is expressed once, by the config line: a carried `enforcing=0` would silently override both that line and an admin's later edit, a carried `selinux=0` would boot every host disabled, against D, and a persistent `autorelabel` relabels and reboots on every boot. When the host had `selinux=` or `enforcing=`, the mode comment says the image does not carry it; `autorelabel` gets an audit row. *Writer's call:* adding `autorelabel` to the two names put to Mark.
- **F. Fleet.** If any host boots non-enforcing, the image boots permissive, and the audit report names those hosts; if any boots disabled, the comment carries the relabel paragraph. *Writer's call:* the disabled half.
- **G. Port labels come from the policy store file** (`active/ports.local`), not `semanage port -l -C`, which reports nothing, silently, on a host without `semanage`.
- **H. A host setting the base already holds is not rendered.** "Already holds", per kind: a boolean, same name and value in the base's `booleans.local`; a label rule, same key (spec and file type) and context in `file_contexts.local`; an equivalence, same subject and target in `file_contexts.subs` or `subs_dist`; a port, same protocol, port and type in `ports.local`; a module, same name with identical decompressed CIL at a local priority; a permissive domain, the type is permissive in the base's store. *Writer's call:* a module with the same name and different content is **not** carried: the render writes a comment naming both and an audit row. `semodule -i` would replace the base's module at the same priority with no error, dropping whatever the base needed it for; that is a silent hazard, so decision 6 makes it a comment.
- **I. Permissive domains are recognised by content.** A module at a local priority whose decompressed CIL, trimmed, is one `(typepermissive T)` statement and nothing else is the permissive domain `T`, whatever its name; it leaves `custom_modules`. Anything more is a module.
- **J. `semodule -d` disabled modules: unchanged** (FIXME and a commented command).
- **K. In-place migration** (the host's `/etc/selinux/config` wins the `/etc` merge) is recorded as an input for the `--in-place` spec (§ 12.2), not designed here.
- **L. Mode not read** (*writer's call*). When neither the config nor `getenforce` could be read, the image keeps the base's mode, nothing is written, and the audit report says the mode was not read. An unread value is not evidence the host was not enforcing.
- **M. Another policy type** (*writer's call*). A host whose `SELINUXTYPE` is not the base's (`mls`, `minimum`) gets one FIXME line naming both; its settings are still written and fail loudly if the base's policy lacks them.
- **N. The README stops coupling `--enforce-container-sigpolicy` to SELinux** (*writer's call*). The condition has never been true on a real scan (§ 3), so removing it and the flag changes no real output; whether to recommend the flag at all is § 12.1.
- **O. Module text travels in the snapshot** (*writer's call*), scrubbed by the file-content redaction pass; a module whose text redaction changed is not carried. § 6.3.
- **P. A fleet's modules** (*writer's call*): same name and same CIL on every host that has it, carried once; same name and different CIL, not carried, with a FIXME naming the hosts on each side, as a boolean conflict is today.

## 5. Approaches considered

**Local policy**

1. **Keep `apply-file-contexts.sh`, rewritten for readability** (the approved spec's proposal L). Rejected: it keeps build-time logic for facts the scan can read, and the RHEL 9 measurement (§ 3) removed the last reason to doubt plain lines.
2. **Plain lines, no base read.** Rejected: hazard (1) and (2) go wrong silently, and every RHEL image gets two no-op `setsebool` lines for the base's own booleans.
3. **Read the base's store, write plain lines, decide the hazards at render.** **Picked** (decision 6).

**Mode**

1. **`SELINUX=permissive` in the image's config.** **Picked** (decision 2, proposal C).
2. **`enforcing=0` in `/usr/lib/bootc/kargs.d/`.** Rejected: it silently overrides an admin who later sets enforcing in the config, and its removal semantics across image updates are bootc's, not the admin's.
3. **Enforcing, with a loud comment listing the risk.** Rejected by decision 1. It is the strongest alternative for redeployed servers with no carried `/var`, and § 13 keeps it as such.
4. **A commented `sed` line.** Rejected by decision 2.

**Permissive domains on RHEL 9.** `semodule -i` of a one-line `(typepermissive T)` CIL works on the 9.8 base without `semanage` (measured), which would keep `policycoreutils-python-utils` off the install line for a host whose only setting is a permissive domain. Rejected by decision 5: the `semanage` line is what an admin writes and reads.

## 6. Scan additions

### 6.1 Host mode

```rust
/// An SELinux mode, as /etc/selinux/config and getenforce name it.
#[serde(rename_all = "snake_case")]
pub enum SelinuxMode {
    Enforcing,
    Permissive,
    Disabled,
}

/// What decides the mode one host boots with, and the mode it ran at scan
/// time. Read by the SELinux inspector.
pub struct HostSelinuxMode {
    /// `SELINUX=` in /etc/selinux/config. `None`: no file, or no such line.
    pub configured: Option<SelinuxMode>,
    /// `SELINUXTYPE=` in the same file. `None` when absent.
    pub policy_type: Option<String>,
    /// The last `selinux=` on /proc/cmdline: `Some(false)` for `selinux=0`.
    pub kernel_selinux: Option<bool>,
    /// The last `enforcing=` on /proc/cmdline.
    pub kernel_enforcing: Option<bool>,
    /// `getenforce`, or /sys/fs/selinux/enforce, at scan time. `None` when
    /// neither could be read.
    pub running: Option<SelinuxMode>,
}

impl HostSelinuxMode {
    /// The mode the host comes up in at its next boot; `None` when nothing
    /// was read.
    pub fn booted(&self) -> Option<SelinuxMode>;
}

/// The mode facts of the hosts a snapshot covers.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelinuxModes {
    Host(HostSelinuxMode),
    /// An aggregate: each input host's facts, by host name. An aggregate
    /// merged again keeps every host.
    Fleet { hosts: BTreeMap<String, HostSelinuxMode> },
}
```

`booted()`, first match wins:

| `kernel_selinux` | `configured` | `kernel_enforcing` | Booted |
|---|---|---|---|
| `Some(false)` | any | any | `Disabled` |
| other | `Some(Disabled)` | any | `Disabled` |
| other | `Some(_)` | `Some(true)` / `Some(false)` | `Enforcing` / `Permissive` |
| other | `Some(m)` | `None` | `m` |
| other | `None` | any | `running` |

`/proc/cmdline` is parsed as the kernel parses it (`kernel_args`, today in `render/safety.rs`). A config value runs to the end of its line and can carry anything, so a `SELINUX=` word other than the three modes, or a `SELINUXTYPE=` value that fails the CIL name rule, is recorded as `None` with a scan warning that names the key, never the value (as `selinux-policy-store.md` requires of the store root).

### 6.2 Base facts

One more field on the approved spec's `BaselineData`, read in the same baseline container, required whenever `baseline` is present (proposal F there): a failed read fails the extraction; an absent file is "none".

```rust
pub struct BaselineData {
    // ... the approved spec's § 6.1 fields
    /// The base's SELinux configuration and local policy store.
    pub selinux: BaseSelinux,
}

/// What the base's packages and builders changed on top of its packaged
/// policy, read from the store `semanage.conf`'s `store-root` names.
pub struct BaseSelinux {
    /// `SELINUX=` in the base's /etc/selinux/config.
    pub configured: SelinuxMode,
    /// `SELINUXTYPE=` in the same file.
    pub policy_type: String,
    /// `booleans.local`.
    pub booleans: BTreeMap<String, bool>,
    /// `file_contexts.local` and `file_contexts.subs`, parsed by the host's
    /// parsers (`parse_file_contexts_local_line`, `_subs_line`).
    pub fcontext_rules: Vec<FcontextRule>,
    /// `file_contexts.subs_dist`: the policy's own equivalences, subject to
    /// target.
    pub policy_equivalences: BTreeMap<String, String>,
    /// `ports.local`.
    pub port_labels: BTreeSet<PortLabelKey>,
    /// Modules at a local priority that are not permissive domains, by
    /// name, each the SHA-256 of its decompressed CIL. The generated
    /// `extra_varrun` and `extra_binsbin` are left out as on the host.
    pub modules: BTreeMap<String, CilDigest>,
    /// Types a permissive-domain module makes permissive (proposal I).
    pub permissive_types: BTreeSet<String>,
}

pub struct PortLabelKey {
    pub protocol: String,
    pub port: String,
    pub label_type: String,
}
```

The module CIL is read as bytes and decompressed by the scan: no tool in the base beyond coreutils is assumed. On the three measured bases this is two booleans, one name or none, and about 30 `subs_dist` lines: under 2 KB.

### 6.3 Host policy

`SelinuxSection` changes:

```rust
pub struct SelinuxSection {
    /// Was `mode: String` (getenforce's output).
    pub mode: SelinuxModes,
    /// Was `Vec<String>` of names. Local modules that are not permissive
    /// domains and not disabled.
    pub custom_modules: Vec<LocalModule>,
    /// Domains a permissive-domain module makes permissive (proposal I).
    pub permissive_types: Vec<PermissiveType>,
    /// A fleet's modules whose CIL differs between hosts. Empty for a host.
    pub module_conflicts: Vec<SelinuxModuleConflict>,
    // disabled_modules, boolean_overrides, boolean_conflicts,
    // fcontext_rules, fcontext_source, fips_mode, port_labels: unchanged
    // types; port_labels now read from ports.local (proposal G).
}

pub struct LocalModule {
    pub name: String,
    /// The highest local priority it is installed at.
    pub priority: u16,
    /// Its decompressed CIL from the policy store.
    pub cil: String,
    pub aggregate: Option<AggregatePrevalence>,
}

pub struct PermissiveType {
    pub name: String,
    pub aggregate: Option<AggregatePrevalence>,
}

pub struct SelinuxModuleConflict {
    pub name: String,
    /// The hosts holding each distinct CIL, each list sorted.
    pub variants: Vec<Vec<String>>,
}
```

**Collection.** `collect_custom_modules` keeps its store walk and its warnings, and reads each local module's `cil` through `PolicyStore::join`, decompressing when the file starts with the bzip2 magic. A module that is a permissive domain goes to `permissive_types`; a module over the read cap, or whose file cannot be read, stays out of both and is a scan warning naming the module, never the store's path. `collect_port_labels` reads `ports.local` (`portcon <protocol> <port or low-high> <context>` lines); an unreadable file is a scan warning, an absent one means none. The `chroot semanage port -l -C` call and `parse_semanage_ports` go.

**Redaction.** The classifier in `render/mod.rs` gains: `mode`, exempt (enums, booleans, host names, a policy type name); `custom_modules[].name`, exempt (module names, as today); `cil`, **scrubbed by the file-content pass**: `redact()` runs `scan_and_redact_scrubbed_field` over each module's text keyed by `selinux/modules/<name>.cil`, as it does over `config.files[].content`; `permissive_types`, exempt (type names); `module_conflicts`, exempt (module and host names); `baseline.selinux`, exempt (read from the base image, not the host). A module whose CIL holds a redaction placeholder (`REDACTION_TOKEN_RE`, as the kargs file tests) is not staged (§ 7.2): a placeholder is not policy.

**Fleet.** `merge_selinux_sections` builds `SelinuxModes::Fleet` from every host's facts in place of `most_prevalent_scalar` on `mode`; takes the union of `permissive_types` with each type's hosts; and merges modules by name and CIL (proposal P). The base facts come from the aggregate's one baseline input (the approved spec's proposal K).

### 6.4 Schema

One change with the approved spec's schema 37, since both land in 0.9.1-beta.1: `SCHEMA_VERSION` goes from 36 to 37 once. **Added:** `baseline.selinux` (required with `baseline`), `selinux.permissive_types`, `selinux.module_conflicts`. **Changed:** `selinux.mode` from a string to `SelinuxModes`; `selinux.custom_modules` from names to `LocalModule`. `ImageMode` (§ 7.1) is a render type and never persists. The approved spec's `**Breaking:**` changelog line gains: the snapshot records the mode a host boots with and the text of its local policy modules; re-scan.

## 7. Render

### 7.1 Image mode

```rust
/// What the image's /etc/selinux/config says. Decided once from the
/// snapshot; read by the Containerfile, audit report, HTML report and README.
pub enum ImageMode {
    /// Every host boots enforcing, or no host's mode was read (proposal L).
    Enforcing,
    /// A host boots permissive, and none boots disabled.
    Permissive,
    /// A host boots disabled. The image boots permissive and the comment
    /// carries the relabel paragraph.
    PermissiveAfterDisabled,
}
```

`SELINUX=disabled` has no variant, so no render path can write it (proposal D). The `sed` is written when `ImageMode` differs from `baseline.selinux.configured`; with no `baseline`, the base is taken to be enforcing.

**Kernel arguments.** A `KARGS_SELINUX_NAMES` list (`selinux`, `enforcing`, `autorelabel`) beside `KARGS_BOOTLOADER_NAMES` in `render/safety.rs`, filtered in `operator_kargs`, so these are neither carried, owed nor counted as unwritable (proposal E).

### 7.2 The policy `RUN`

Order, each part only when it has something to say:

1. `sed` on `SELINUX=` (§ 7.1).
2. `semodule -i` naming each carried module file, then `rm -rf` of the copied directory: a later line may use a type a module defines.
3. One `setsebool -P` (approved § 7.7).
4. Equivalences, the render's `/srv` one first, then the host's in store order.
5. Label rules, in store order.
6. `semanage port -a`, in store order.
7. `semanage permissive -a`, one per domain: last, because a domain can come from a module.

Module files are staged by both export paths at `selinux/modules/<name>.cil` and copied by one `COPY selinux/modules/ /tmp/selinux-modules/` directly before the `RUN`. The names pass `is_module_name`, so each is a safe file name and an unquoted operand; a refused name keeps today's FIXME. A module that is not carried (same name in the base with other content, a fleet conflict, a redaction placeholder) gets one comment line naming it and why, and an audit row; for the last, the comment says `semodule -c -E <name>` on the host writes it. Disabled modules keep today's lines (proposal J).

**Hazards** (decision 6). The equivalence subjects are the base's `subs` and `subs_dist`, the host's carried equivalences, and the render's `/srv` one.

- **(1)** The render adds `/var/srv = /srv` when `baseline.paths` says `/srv` is a link to `/var/srv` and the host has a `/srv` rule. If the base already maps `/var/srv` to `/srv`, nothing is written. If it maps it elsewhere, the line becomes:
  ```dockerfile
  # /var/srv follows /opt in this base, so the /srv equivalence is not added:
  # adding it would replace that mapping without an error. Decide which one
  # /var/srv should follow and add it with semanage fcontext -a -e.
  ```
- **(2)** A label rule whose spec is a subject `S` or `S(/.*)?` becomes:
  ```dockerfile
  # '/var/srv(/.*)?' httpd_sys_content_t is not added: this image labels
  # /var/srv like /srv, so semanage would store the rule and never use it.
  # Write the rule for /srv instead.
  ```

A spec below a subject is written and fails loudly with semanage's own instruction (§ 3). Each hazard and each base-held setting left out is an audit row.

### 7.3 Teaching comments

Above the `COPY` and `RUN`, in this order. Within the voice rules; the builder may tighten the wording (§ 11).

**Permissive host:**

```dockerfile
# SELinux mode: the source host booted permissive, so this image does too.
# Enforcing is the default on RHEL and Fedora. Permissive logs what SELinux
# would deny and allows it, so an application that needs a denied access
# keeps working. To return to enforcing, run the workload on this image and
# list its denials with `ausearch -m AVC -ts boot` (audit package) or
# `journalctl -b -g 'avc: +denied'`. Fix each with a boolean, a file
# context or a policy module, then delete the sed line below and rebuild.
```

When the host's mode came from a kernel argument, one more sentence: "The host set enforcing=0 on its kernel command line; this image does not carry it, so the sed line is the only place the mode is set."

**Disabled host**, replacing the first sentence:

```dockerfile
# SELinux mode: the source host booted with SELinux disabled. This image
# boots permissive instead. Never set it to disabled: bootc then stores the
# image's own files without labels, and a host cannot relabel /usr.
# Files written while SELinux was off have no labels. Relabel data you bring
# from that host, under /var or restored from backup, while this image runs
# permissive: restorecon -RF /var, or only the restored paths. Touching
# /.autorelabel does not work here; the root filesystem is read-only. The
# longer the host ran disabled, the more there is to relabel, and returning
# to enforcing may not be practical.
```

followed by the permissive paragraph from "Enforcing is the default". A fleet names the hosts in one line: "Hosts that booted permissive: web1, web2."

**Local policy** (the approved spec's § 7.7 paragraph, without the script sentence), then the `/srv` sentence when that equivalence is written, then one sentence per permissive domain list:

```dockerfile
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
```

### 7.4 Elsewhere

- **Audit report:** the Mode row gives the booted mode, how it was set (config, kernel argument) and the image's mode; a row when `running` differs from `booted`; a row for mode not read, another policy type, a left-out `autorelabel`, each hazard, each base-held setting left out (by name), each module not carried; in a fleet, the hosts by booted mode and each permissive domain's hosts.
- **HTML report:** shows the booted mode where it shows `getenforce`'s string today.
- **README:** the `--enforce-container-sigpolicy` branch goes (proposal N).
- **Refine:** no new control. The Containerfile and audit views show the new output.

### 7.5 Before and after

**Gate B RHEL 10.2 export** (host enforcing, no SELinux kernel arguments). Before, lines 345 to 393: the header; the module FIXME and its four instruction lines for `permissive_rhcd_t`; a count comment and four `RUN setsebool -P`; a 6-line count paragraph; the 8-line `dnf install policycoreutils-python-utils` and its 2-line comment; a 5-line replay paragraph; a 4-line equivalence paragraph; two guarded `semanage fcontext` `RUN` lines of 4 and 7 lines; a port comment and `RUN semanage port`: 49 lines, 8 layers. The approved spec alone makes it about 14 lines, 2 layers and a 75-line script.

After (the 10.2 base has `semanage` and both virt booleans):

```dockerfile
# === Security & Access Control ===
# SELinux settings from the source host that this base does not already
# have, in one RUN: every RUN that changes the policy stores a full copy of
# it. bootc labels the image's files when it pulls the image, so nothing
# here runs restorecon. Data you restore into /var keeps the labels it
# arrived with; run restorecon -R on it.
# /srv is a link to /var/srv on this base; the equivalence makes /srv rules
# apply there.
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
RUN setsebool -P httpd_can_network_connect=on httpd_can_network_relay=on \
 && semanage fcontext -a -e /srv /var/srv \
 && semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?' \
 && semanage port -a -t http_port_t -p tcp 8081 \
 && semanage permissive -a rhcd_t
```

15 lines, 1 layer, no script. The whole Containerfile: about 238 lines and 27 layers (12 `RUN`, 15 `COPY`), against the approved spec's 237 and 28.

**Stock no-drift RHEL 10.2 host.** Before, lines 91 to 99: the header, the module FIXME with its four instruction lines for `permissive_rhcd_t`, a count comment, `RUN setsebool -P virt_use_nfs on` and `RUN setsebool -P virt_sandbox_use_all_caps on`: 9 lines, 2 layers. After:

```dockerfile
# === Security & Access Control ===
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
RUN semanage permissive -a rhcd_t
```

4 lines, 1 layer. On a RHEL 9 base the install line also gains `policycoreutils-python-utils`.

## 8. Code that goes and comes

| Where | Goes | Comes |
|---|---|---|
| `render/selinux.rs` | `FCONTEXT_SCRIPT`, `FCONTEXT_SCRIPT_IN_IMAGE`, `FCONTEXT_SCRIPT_HEADER`, `write_fcontext_script` and the script generator; the rest the approved spec § 8 removes | The policy `RUN` builder, the hazard decisions, the base subtraction |
| `render/containerfile.rs` | The per-line SELinux block and the module FIXME | The `COPY` and one `RUN` from `render/selinux.rs` |
| `render/safety.rs`, `render/configtree.rs` | | `KARGS_SELINUX_NAMES` and its filter |
| `render/readme.rs` | The `--enforce-container-sigpolicy` branch | |
| `collect/inspectors/selinux.rs` | `collect_port_labels`' `chroot semanage`, `PORT_RE`, `parse_semanage_ports`; `collect_selinux_mode` as a string | Mode facts, CIL reads, the permissive check, the `ports.local` parser |
| `collect/src/baseline.rs` | | `BaseSelinux` extraction |
| `core/aggregate/merge.rs` | `most_prevalent_scalar` on `mode`; `dedup_strings` on modules | Fleet mode, permissive union, module merge |
| Both export paths | `selinux/apply-file-contexts.sh` | `selinux/modules/*.cil` |

A bzip2 decoder becomes a dependency of `collect`: every store module is compressed, and neither the host nor the base is assumed to have `bzcat`.

## 9. Tests

Output contract, never plan internals; table-driven where cases share a template; every "nothing" row asserts the absence of what neighbouring rows render.

### 9.1 Output contract

- **Mode table.** One row per (config, `selinux=`, `enforcing=`, `getenforce`, base `SELINUX=`): the Containerfile's mode lines, the kargs.d file, and the audit rows. Enforcing everywhere: nothing. Config permissive: `sed` and the permissive paragraph. Config enforcing with `enforcing=0`: `sed`, the kernel-argument sentence, `enforcing=0` absent from kargs.d. `selinux=0` with config enforcing, and config disabled: `sed` to permissive and the relabel paragraph. Config enforcing, running permissive: nothing, one audit row. Nothing readable: nothing, the not-read row. Host enforcing on a base configured permissive: `sed` to enforcing.
- **Never disabled.** Over every fixture and a property test over generated snapshots: no output file of either export contains `SELINUX=disabled`, and no kargs.d file contains `selinux=`, `enforcing=` or `autorelabel`; `quiet foo=1 selinux=0 enforcing=0 autorelabel=1` yields `kargs = ["foo=1"]`, nothing owed, nothing unwritable.
- **Base subtraction**, one row per kind of proposal H: held renders nothing and an audit row; differing renders the line. A same-named module with other CIL: comment, no `semodule` line, no staged file.
- **Permissive recognition.** `permissive_x` with `(typepermissive x)`; `myperm` with the same; trailing newline and surrounding spaces; `permissive_x` with a second statement (a module); compressed and plain store files.
- **Hazards.** Base `subs` maps `/var/srv` to `/opt`: the hazard (1) comment, no `-a -e`, the `/srv` label rules still written. `subs_dist` already has `/var/srv /srv`: no equivalence line. A rule on `/var/srv` and on `/var/srv(/.*)?`: the hazard (2) comment each. A rule on `/var/srv/www(/.*)?`: written.
- **Modules.** The staged `selinux/modules/<name>.cil` equals the snapshot's CIL in the CLI tarball and refine's download; the `semodule -i` line names each file in name order and precedes `setsebool`; a module with a redaction placeholder is not staged and gets its comment; a refused name keeps its FIXME.
- **Order and grouping.** A fixture with every part: one `COPY`, one `RUN`, parts in § 7.2's order. No fixture's Containerfile contains `apply-file-contexts`, `semanage fcontext -l`, `semanage fcontext -d` or `||`.
- **Ports.** `ports.local` with a tcp port, a udp port and a range parses to three labels, on a mocked host with no `semanage`; an unreadable file is one warning naming no path.
- **Fleet.** Three hosts, enforcing, permissive and disabled: the relabel paragraph and the hosts line; the audit report names each host's mode. Two hosts with one module name and different CIL: the conflict FIXME naming both sides, no staged file. A permissive domain on one host of two: written, the audit row names that host. An aggregate merged again keeps every host's mode.
- **Schema.** Version 37 round-trips `SelinuxModes` in both variants and `LocalModule`; a 37 snapshot whose `baseline` lacks `selinux` is refused.
- **Redaction.** A sentinel credential in a module's CIL is absent from every file of both exports and from refine's view; the classifier match stays exhaustive.
- **README.** No fixture's README contains `--enforce-container-sigpolicy`.
- **Base unknown.** No subtraction, no hazard comments, the base taken as enforcing.

No stub-`semanage` shell tests remain: no rendered script decides anything at build time.

### 9.2 Real base, no build

With `podman run --network none` in `rhel10/rhel-bootc:latest`, and in `rhel9/rhel-bootc:latest` after installing `policycoreutils-python-utils` from the UBI 9 repositories: the gate B policy `RUN` exits 0 and `matchpathcon /var/srv/www/x` gives `httpd_sys_content_t`; a CIL read from a package-mode host's store (driftify's `myapp`) installs with `semodule -i` and `semodule -l` lists it; the `sed` leaves `SELINUX=permissive` and `SELINUXTYPE=targeted`; `semanage permissive -a rhcd_t` on the 10.3 base, which ships `rhc`, leaves `permissive_rhcd_t` and `semanage permissive -l` lists `rhcd_t` as customized. The base-fact extraction on 9.8, 9.9 and 10.3 gives § 3's store contents.

### 9.3 Real build and boot

On the RHEL 9 and 10 VMs: a host set permissive in its config, scanned, built and installed with `bootc install to-existing-root`, boots with `getenforce` `Permissive`, and both denial commands of the comment show an AVC from a planted denial; deleting the `sed` line and switching gives `Enforcing`. A host booted with `selinux=0`: after install, data restored into `/var` shows `unlabeled_t` until `restorecon -RF` and correct labels after, and `/.autorelabel` cannot be created. A ports-only RHEL 9 host without `semanage` reports its port label. These settle the source-read rows of § 3 before the comments ship.

## 10. Backlog items

Read in inspectah-team `workflow/backlog/inspectah/`. This spec does not edit them.

| Item | Still right at `ebe2bc03` | What this spec does |
|---|---|---|
| `inspectah-selinux-section-reads-nothing-like-a-hand-written-containerfile` (open) | Partly; the guards moved into the script on 2026-12-04 | **Closes**, with the approved spec: the script it kept is removed |
| `inspectah-selinux-precondition-installs-a-package-the-rhel-10-base-already-has` (open) | Yes | Closed by the approved spec; unchanged here |
| `inspectah-semanage-port-not-idempotent-against-target-policy` (open) | **No, stale:** `port -a` on a defined port modifies with exit 0 on 10.3, 9.8 and 9.9 (§ 3) | **Closes:** the plain line stays, now measured |
| `inspectah-srv-equivalence-is-unmeasured-on-the-rhel-10-base` (open) | Yes as written (a doc comment on `VAR_SYMLINKED_TOPLEVELS`) | **Closes:** the constant goes (approved § 8) and the equivalence is decided from base facts (§ 7.2) |
| `inspectah-composefs-native-may-invalidate-relabel-claim` (open, watch) | Yes | **Leaves.** The "nothing here runs restorecon" sentence stays, so the watch stays |
| `inspectah-selinux-custom-modules-read-from-the-wrong-store` (closed) | Yes | Builds on it: CIL is read through the same `PolicyStore` |
| `inspectah-selinux-misses-persistently-set-booleans` (closed) | Yes; its two virt booleans come from `container-selinux` | Those two are now subtracted as base-held |

## 11. Docs, changelog, left to the builder

**Docs.** The build how-to's SELinux part: the image mode, the teaching paragraphs, the relabel steps, carried modules and permissive domains, what the base already holds, and the two hazard comments. The output-artifacts reference: `selinux/modules/` in, `selinux/apply-file-contexts.sh` out. `process-docs/skills/selinux-policy-store.md`: `ports.local`, the CIL read and decompression, permissive recognition, the base store.

**CHANGELOG `[Unreleased]`.** The schema 37 `**Breaking:**` line as § 6.4 extends it. Added: hand-built SELinux policy modules and permissive domains are carried into the image. Changed: an image from a host that was not enforcing boots permissive, with instructions for returning to enforcing; SELinux settings the base image already has are not written; the SELinux section is plain lines and `selinux/apply-file-contexts.sh` is gone. Fixed: port labels are read on hosts without `semanage`; the kernel arguments file no longer copies `selinux=0` or `enforcing=0`.

**Left to the builder:** how the base reads are grouped into `podman exec` calls and how the CIL bytes leave the container; the bzip2 crate (justified per the dependency rule); the CIL read cap, as a named constant; exact comment wording within the voice rules; the HTML report's presentation; where `kernel_args` lives so `collect` can reach it.

## 12. Follow-ups

1. **`--enforce-container-sigpolicy`** (proposal N): whether the README should recommend it, on what condition. It has nothing to do with SELinux.
2. **`--in-place` input.** A host that ran permissive has edited `/etc/selinux/config`, so on the merge path its own file wins and the image's `sed` does not arrive; only a kernel argument would override it. Whether PR #2586's install-time relabel of the kept `/var` reads the image's config or the merged host's is not traced.
3. **A support statement** on SELinux-disabled bootc images, before inspectah states a support position. This spec states none.

## 13. Strongest case against

- **Permissive is a quiet long-term state.** It allows every denial, so label debt grows in `/var` with nothing failing, and every rebuild carries it forward. A host that later edits its config stops taking the image's line, so "return to enforcing later" may never happen, and a learning tool that writes `SELINUX=permissive` teaches it as a normal end state. For redeployed servers with no carried `/var`, enforcing with a loud comment breaks in testing, where breakage belongs.
- **A snapshot of the base is not the base.** `:latest` moves (the approved spec's decision 2 puts that on the user). A base that drops a setting this render left out because the base held it (`container-selinux` stops setting `virt_use_nfs`) loses it silently. A base that adds an equivalence on `/var/srv` after the scan has it silently replaced by `-a -e`. `verify-base.sh` checks neither.
- **Carried modules age.** A module built against the host's policy can fail against a newer base's, at build time, which is loud but blocks the whole image on one module; or it can load and grant access the newer policy confines differently. `audit2allow` output from years ago is the common case.
- **The relabel and denial guidance is read, not run.** The `/.autorelabel` failure, `restorecon -RF /var` on a bootc host, and both denial commands come from source and file reads; the 10.2 base has no `audit` package, so `ausearch` works only when the host's install list brings it.
- **Content recognition can misfile.** A module named for its purpose whose whole content is one `typepermissive` becomes a `semanage permissive` line under another name. The policy result is the same; the admin's name is lost.

**Evidence that would change this design:**

- A booted run showing that PR #2586's relabel of preserved `/var`, or a first-boot `restorecon`, leaves no `unlabeled_t` content: then permissive buys nothing on the in-place path either, and decision 1 could become per use case.
- A Red Hat statement that permissive bootc images are unsupported or discouraged in production.
- A base minor release that changes `booleans.local`, `subs` or `subs_dist`: that would argue for a `verify-base.sh` check of the facts § 7.2 relied on.
- A carried module failing against a newer base on a real host: that would argue for commenting modules rather than loading them, or for a per-module audit row with the policy version it was built against.
