# SELinux Mode and Policy: Teach the Mode, Carry the Policy, Read the Base

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-05 |
| Status | Implemented on inspectah main: Landing C `23679ae3` (SELinux facts), Landing D `a3f51001` (mode, policy `RUN`, carried modules, reports), the real-host fixes `d30f94b3`, and the docs commit that moves this file. The decisions in § 4.1 are Mark Russell's (2026-12-04 and 2026-12-05). |
| Release | 0.9.1-beta.1 (the tag waits on this spec, 2026-12-05). |
| Scope | What the scan records about the SELinux mode a host boots with; the base image's SELinux configuration and local policy store, read from the baseline container; carrying hand-built policy modules and permissive domains; reading port labels from the policy store; what the Containerfile writes for the mode and the local policy; which SELinux kernel arguments the kargs.d file carries; the fleet rule for mode. |
| Out of scope | The `--in-place` scan mode (§ 12.2 records an input). Booleans, file contexts and ports beyond what changes here: the one-`RUN` grouping and the install-line rule are the Containerfile simplification spec's (§ 2 below). The refine UI. |
| Backlog items | § 10 lists the seven read for this spec and what it does to each. |
| Inputs | `process-docs/specs/implemented/2026-12-05-containerfile-simplification.md` (approved at `ebe2bc03`; "the approved spec" below). The 2026-12-05 measurements of the RHEL bootc bases' SELinux local store and of plain `semanage` lines on them. The 2026-12-05 source reading of SELinux mode on bootc (bootc `fb3813d`, ostree `91a4ea8`, bootc PR #2586 at `3bfd5e3`). Facts this spec needs are restated where used. |
| Verified | Code read at inspectah `ebe2bc03` (2026-12-05); the symbol name is the identifier. The before excerpts are the gate B RHEL 10.2 single-host export and the stock no-drift scan of the same day (rendered at `0c3488ac`, 2026-12-04). Measured 2026-12-05 with `podman run --network none`: the local store of `rhel9/rhel-bootc:9.8`, `rhel9/rhel-bootc:latest` (9.9) and `rhel10/rhel-bootc:latest` (10.3) (§ 3); plain `semanage` `-a` lines on 10.3 (policycoreutils 3.11-1) and on 9.8 and 9.9 after installing `policycoreutils-python-utils` from the public UBI 9 repositories (3.6-9) (§ 3); how `semanage permissive -a` stores a domain, and `semodule -i` of a one-line permissive CIL on 9.8; the bases' `/usr/lib/bootc/kargs.d/` and `modules/disabled/` (§ 3). Read from source, not run: everything § 3 says about labeling, `selinux=0`, `/.autorelabel`, kernel-argument precedence, module priority selection, the disabled state a module keeps across `semodule -i`, and libselinux's config parsing (SELinux 3.6). Nothing was built with `podman build` and nothing was booted; § 9.3 names those checks. |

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
- **What the bases already hold** (measured 2026-12-05): `booleans.local` with `virt_use_nfs=1` and `virt_sandbox_use_all_caps=1` on 9.8, 9.9 and 10.3, set by `container-selinux`'s `%post`; no `file_contexts.local`, `file_contexts.subs` or `ports.local` content; no permissive domain; at priority 400, nothing on RHEL 9 and only the generated `extra_varrun` on 10.3. No `/var/srv` line in `file_contexts.subs_dist` on any of them. Nothing in `modules/disabled/` and no file in `/usr/lib/bootc/kargs.d/`. `SELINUX=enforcing`, `SELINUXTYPE=targeted` on all three.
- **Plain `semanage ... -a` is safe on RHEL 9 and 10, with two exceptions** (measured 2026-12-05 on 10.3 with policycoreutils 3.11-1, and on 9.8 and 9.9 with 3.6-9): an existing key, policy-defined or local, for a label rule, an equivalence or a port is "already defined, modifying instead", exit 0. A missing type, port type or boolean fails loudly. The exceptions are silent: **(1)** `-a -e /srv /var/srv` when `/var/srv` is already equivalent to something else replaces that mapping with exit 0; **(2)** a label rule whose spec is exactly an equivalence subject, or `subject(/.*)?`, is stored with exit 0 and never applies (`matchpathcon` keeps the old type). A spec below a subject is refused with exit 1 and a message naming the path to use. On RHEL 9 the `policycoreutils-python-utils` install upgrades `policycoreutils` from 3.6-5 to 3.6-9 on 9.8, so the build runs the newest 3.6 `semanage`, not the base's.
- **A permissive domain is a module.** `semanage permissive -a T` writes `permissive_T` at priority 400, whose whole decompressed CIL is `(typepermissive T)`. A hand-written module with that content under another name is the same rule to the policy; `semanage permissive -l` sorts by name alone. Already permissive: exit 0, no change. Type not in the policy: exit 1.
- **Module files.** `active/modules/<priority>/<name>/cil` is bzip2-compressed by default; `bzip-blocksize=0` in `semanage.conf` stores it plain. libsemanage keeps a `cil` for every module, whatever language it was installed from.
- **Which copy of a module is in effect** (source reading, libsemanage `semanage_store.c`): of all the copies of one name, at 100 (the base policy), 200 (packages) and any local priority, the highest priority is the one the policy is built from; a name listed in `modules/disabled/` has none. A lower copy is kept in the store and does nothing. `semodule -i` installs at 400. Installing a name listed in `modules/disabled/` replaces the copy and leaves the module disabled, with only a warning (`direct_api.c`).
- **File-context precedence.** Among local label rules, the newer rule wins where two expressions match (the store files keep insertion order; `FcontextSource`). `semanage fcontext -a` on a key already present modifies it in place and does not move it.
- **Config parsing** (source reading, libselinux `selinux_config.c`). The boot reads `SELINUX=` with `selinux_getenforcemode`: the first line that begins with `SELINUX=` and whose value, after leading blanks, starts with `enforcing`, `permissive` or `disabled` in any case. The rest of the line is ignored, so `SELINUX=permissive # for now` is permissive, and a `SELINUX=` line that names no mode is skipped. `SELINUXTYPE=` is read by `init_selinux_config`.
- **Mode and labeling** (source reading, bootc `fb3813d`, ostree `91a4ea8`): ostree loads the image's policy when the image's `/etc/selinux/config` says `enforcing` or `permissive`, and bootc labels the derived layers from it on import. Permissive and enforcing label identically. An image whose config says `disabled` has no policy for ostree, so its derived layers are committed unlabeled, and a host cannot relabel `/usr`. `/etc/selinux/config` is `%config(noreplace)` and flows through the `/etc` three-way merge; a host that edited it keeps its own copy whole.
- **Kernel arguments.** `selinux=0` disables SELinux whatever the config says; `enforcing=0` or `enforcing=1` overrides the config's mode at policy load (recalled, libselinux `selinux_init_load_policy`). A kargs.d argument is image-tracked, comes from the base's files as well as the derived image's, and silently overrides a host admin's later edit of the config. Kernel arguments set on the machine survive an update or a switch, and so does an `/etc/selinux/config` the host changed locally.
- **Relabeling on these bases** (source reading and image file reads): `/` is a read-only composefs mount, so `touch /.autorelabel` fails; the stock `selinux-autorelabel-mark.service` swallows that failure. bootc has no first-boot `/var` relabel. `restorecon` and `fixfiles` work on `/etc` and `/var`.
- **The `rhc` packaging gap.** `rhc`'s `%post` runs `semanage permissive --add rhcd_t` only when `/var/lib/selinux/targeted` exists. On a package-mode host it does; on a bootc base the store is under `/etc/selinux`, so a bootc base can have `rhcd_t` enforcing. Measured 2026-12-06, the release decides it: the RHEL 10.2 base already holds `permissive_rhcd_t` (10.2's `rhc` adds it in `%post`), and the RHEL 10.3 base, which ships `rhc`, does not, so it has `rhcd_t` enforcing. So does any RHEL 9 image that installs `rhc`. A package-mode host with `rhc` has `permissive_rhcd_t`. This is a fact about the package, not something inspectah acts on; carrying the host's permissive domain (decision 5) restores the package-mode behavior.
- **Today's mode field is runtime state, and the README check on it never fires.** `collect_selinux_mode` stores `getenforce`'s output, `Enforcing` on gate B, which `setenforce` changes for one boot. `render/readme.rs` adds `--enforce-container-sigpolicy` when `sel.mode == "enforcing"`, lower case, so it has never printed for a real scan.
- **Today's kargs.d carry would copy `selinux=0` and `enforcing=0`.** Neither is in `KARGS_BOOTLOADER_NAMES` (`render/safety.rs`), so `operator_kargs` passes both into `inspectah-migrated.toml`.

## 4. Decisions

### 4.1 Decided

1. **Teach, don't carry, the mode.** When inspectah must pick a mode for a host that was not enforcing, it picks permissive: "if you have to make a bad decision, make it permissive". Permissive beats enforcing, which breaks things, and disabled (Mark Russell, 2026-12-04).
2. **A host that was not enforcing gets an image that boots permissive**: a live line, not a commented one, with a comment that teaches how to find denials and return to enforcing (Mark Russell, 2026-12-05).
3. **Enforcing is the default on RHEL and Fedora**; the teaching comment says so, rather than "the RHEL default" (Mark Russell, 2026-12-05).
4. **Disabled hosts:** inspectah says plainly that data written while SELinux was off has no label or the wrong one (`default_t`) and may need a relabel, and that depending on how long it was off, returning to enforcing may not be practical (Mark Russell, 2026-12-04).
5. **A domain made permissive on the host (`semanage permissive -a`) is carried** as a live `semanage permissive -a <type>` line (Mark Russell, 2026-12-05).
6. **Approach A.** The scan reads the base image's SELinux local store and the render writes plain lines; `selinux/apply-file-contexts.sh` is removed. Settings the base already holds are not rendered. The two silent hazards (§ 3) are decided at render time and written as a comment instead of the line (Mark Russell, 2026-12-05). This supersedes the approved spec's proposal L and the script parts of its § 7.7, and does its § 14.4 follow-up (§ 2).
7. **Hand-built policy modules are carried.** The scan copies each local module's CIL from the host's policy store into the build context, and the Containerfile loads it with `semodule -i`. A module that does not fit the target policy fails the build loudly at that line (Mark Russell, 2026-12-05).
8. **Settled in the approved spec and not reopened:** one `setsebool -P` for all booleans; one policy `RUN`; `policycoreutils-python-utils` on the main install line only when the base lacks `semanage`; scripts admins read are human-readable (its decision 4).
9. **Standing rules:** gather, don't guard (Mark Russell, 2026-12-05). Cut edge cases that keep failing review when the common case stays easy (Mark Russell, 2026-11-29). No backwards-compatibility promise before 1.0: no compat code, the schema version goes up, re-scan (Mark Russell, 2026-11-20).
10. **Local label rules are replayed whole, in the host's order, and never compared against the base.** This narrows decision 6's "settings the base already holds are not rendered" (Mark Russell, 2026-12-05). Where two local expressions match one path the newer wins, and `-a` on a key already present modifies it in place (§ 3). So the base's own local label rules stay older than every carried rule, and a carried rule that overlaps one wins whatever the host's order was; leaving out the ones the base holds does not change that, and planning around it would take the delete-and-re-add logic decision 6 removed with the script. No RHEL base holds a local label rule (§ 3), so on them the replay reproduces the host's order exactly. A base that does hold one gets one comment, that its precedence against the carried rules is not planned, and an audit row. Subtraction still applies to booleans, equivalences, ports and modules, where leaving out what the base holds changes nothing.
11. **Every host-derived token the policy `RUN` writes is a checked value** (§ 7.2), at the render for every kind and, for module names, at deserialization too (Mark Russell, 2026-12-05).
12. **Record what decides the boot mode**, as an enum, not a string: `SELINUX=` and `SELINUXTYPE=` from `/etc/selinux/config`, `selinux=` and `enforcing=` from `/proc/cmdline`, and `getenforce`. § 6.1 (Mark Russell, 2026-12-05).
13. **The decision follows the mode the host boots with** (config plus kernel arguments, § 6.1's table). A runtime-only difference, such as `setenforce 0` on a host configured enforcing, leaves the image enforcing and is an audit row (Mark Russell, 2026-12-05).
14. **Mode lines.** An enforcing host gets nothing about mode. A permissive or disabled host gets one `sed` on `SELINUX=` in `/etc/selinux/config`, as a `RUN` line of its own ahead of the policy `RUN`, with the teaching comment; disabled adds the relabel paragraph (data under `/var`, `restorecon -RF`, done while permissive, `/.autorelabel` does not work here). The config file rather than a kernel argument, because it is the line a person writes and deleting it is the obvious way back. The `sed` is written whenever the mode the hosts call for differs from the base's `SELINUX=`, so a base that ever ships permissive gets `SELINUX=enforcing` for an enforcing host by the same line. A base with no `SELINUX=` line gets no `sed`: a comment says the image's mode is not set and which mode the hosts call for, and an audit row. A base whose own kargs.d sets `selinux=` or `enforcing=` gets a comment naming them, since they override the config line, and an audit row; inspectah does not remove them (Mark Russell, 2026-12-05).
15. **Never write `SELINUX=disabled` or `selinux=0` into an image.** A disabled image leaves the derived layers unlabeled and the host cannot repair `/usr` (§ 3) (Mark Russell, 2026-12-05).
16. **The kargs.d file leaves out `selinux=`, `enforcing=` and `autorelabel`.** The mode is expressed once, by the config line: a carried `enforcing=0` would silently override both that line and an admin's later edit, a carried `selinux=0` would boot every host disabled, against decision 15, and a persistent `autorelabel` relabels and reboots on every boot. When the host had `selinux=` or `enforcing=`, the mode comment says the image does not carry it; `autorelabel` gets an audit row (Mark Russell, 2026-12-05).
17. **Fleet.** If any host boots non-enforcing, the image boots permissive, and the audit report names those hosts; if any boots disabled, the comment carries the relabel paragraph (Mark Russell, 2026-12-05). Mark accepts this rule for now; he expects fleet mode to become majority rule, with an override in refine (§ 12.4) (Mark Russell, 2026-12-05).
18. **Port labels come from the policy store file** (`active/ports.local`), not `semanage port -l -C`, which reports nothing, silently, on a host without `semanage` (Mark Russell, 2026-12-05).
19. **A host setting the base already holds is not rendered.** "Already holds", per kind: a boolean, same name and value in the base's `booleans.local`; an equivalence, same subject and target in `file_contexts.subs` or `subs_dist`; a port, same protocol, port and type in `ports.local`; a module, permissive domains included (decision 20), same name with the same CIL as the base's copy in effect at a local priority. Label rules are not subtracted (decision 10). A carried module whose name is in the base's module inventory (§ 6.2: every name in effect at a local priority, generated ones included, and every name the base turned off) and that the base does not hold is **not** carried: the render writes a comment naming it and why, and an audit row. With other content in the base, `semodule -i` would replace the base's module with no error, dropping whatever the base needed it for; with the name turned off in the base, it would install the host's module turned off, with only a warning. Both are silent hazards, so decision 6 makes them comments (Mark Russell, 2026-12-05).
20. **A permissive domain is the module `semanage permissive -a` writes.** A carried module named `permissive_T` whose CIL, trimmed, is exactly `(typepermissive T)`, with `T` a valid CIL name, renders as `semanage permissive -a T`, which writes that same module. Any other module, including a hand-named one holding only a `typepermissive`, is loaded with `semodule -i` under its own name. Since the image installs the module name the host had, every name check (decisions 19 and 27) runs on one namespace, before the render decides which line to write. A `typepermissive` anywhere in a carried module is named in the comment and the audit report (§ 7.3) (Mark Russell, 2026-12-05).
21. **`semodule -d` disabled modules: unchanged** (FIXME and a commented command) (Mark Russell, 2026-12-05).
22. **In-place migration** (the host's `/etc/selinux/config` wins the `/etc` merge) is recorded as an input for the `--in-place` spec (§ 12.2), not designed here (Mark Russell, 2026-12-05).
23. **Mode not read.** A host whose `booted()` is `None` does not count. When no host counts, the image keeps the base's mode (`ImageMode::KeepBase`, § 7.1), nothing is written, and the audit report says the mode was not read; a base configured disabled is the one exception, and gets permissive (decisions 1 and 15). In a fleet, the hosts that count decide, and the audit report names the rest. An unread value is not evidence the host was not enforcing (Mark Russell, 2026-12-05).
24. **Another policy type.** A host whose `SELINUXTYPE` is not the base's (`mls`, `minimum`) gets one FIXME line naming both; its settings are still written and fail loudly if the base's policy lacks them (Mark Russell, 2026-12-05).
25. **The README stops coupling `--enforce-container-sigpolicy` to SELinux.** The condition has never been true on a real scan (§ 3), so removing it and the flag changes no real output; whether to recommend the flag at all is § 12.1 (Mark Russell, 2026-12-05).
26. **Module text travels in the snapshot**, scrubbed by the file-content redaction pass; a module whose text redaction changed is not carried. § 6.3 (Mark Russell, 2026-12-05).
27. **A fleet's modules:** same name and same CIL on every host that has it, carried once; same name and different CIL, not carried, with a FIXME naming the hosts on each side, as a boolean conflict is today. A conflict keeps each variant's digest and hosts, so merging an aggregate again gives what merging its hosts directly gives (Mark Russell, 2026-12-05).

## 5. Approaches considered

**Local policy**

1. **Keep `apply-file-contexts.sh`, rewritten for readability** (the approved spec's proposal L). Rejected: it keeps build-time logic for facts the scan can read, and the RHEL 9 measurement (§ 3) removed the last reason to doubt plain lines.
2. **Plain lines, no base read.** Rejected: hazard (1) and (2) go wrong silently, and every RHEL image gets two no-op `setsebool` lines for the base's own booleans.
3. **Read the base's store, write plain lines, decide the hazards at render.** **Picked** (decision 6).

**Mode**

1. **`SELINUX=permissive` in the image's config.** **Picked** (decisions 2 and 14).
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
    /// `SELINUX=` in /etc/selinux/config, read as libselinux reads it.
    /// `None`: no file, or no line naming a mode.
    pub configured: Option<SelinuxMode>,
    /// `SELINUXTYPE=` in the same file. `None` when absent.
    pub policy_type: Option<String>,
    /// The last `selinux=` on /proc/cmdline: `Some(false)` for `selinux=0`.
    pub kernel_selinux: Option<bool>,
    /// The `enforcing=` the policy loader applies, each occurrence read
    /// with the loader's rules. `None` when none counts, and also when two
    /// occurrences read differently: RHEL 9.8's loader takes the first and
    /// RHEL 10.2's the last (measured 2026-12-06), so the scan records it as
    /// unknown with a scan warning. Identical repeats keep their value.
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

When `kernel_enforcing` is `None` because the occurrences disagreed, the rows read it as absent: the booted mode is the configured mode, then the running mode.

`/proc/cmdline` is parsed as the kernel parses it (`kernel_args`, today in `render/safety.rs`). `/etc/selinux/config` is parsed as libselinux parses it (§ 3), by one parser the host and the base share: `configured` is the first `SELINUX=` line that names a mode, whatever follows the word. A config with no such line, or a `SELINUXTYPE=` value that fails the CIL name rule, records `None` with a scan warning that names the key, never the value (as `selinux-policy-store.md` requires of the store root).

### 6.2 Base facts

One more field on the approved spec's `BaselineData`, read in the same baseline container, required whenever `baseline` is present (proposal F there): a failed read or decompression fails the extraction and leaves no `baseline`; an absent file is "none", and an absent or incomplete config is `None` in the field it would fill. Failing the extraction instead would throw away every base fact for an SELinux gap the render can state in one comment.

```rust
pub struct BaselineData {
    // ... the approved spec's § 6.1 fields
    /// The base's SELinux configuration and local policy store.
    pub selinux: BaseSelinux,
}

/// What the base's packages and builders changed on top of its packaged
/// policy, read from the store `semanage.conf`'s `store-root` names.
pub struct BaseSelinux {
    /// `SELINUX=` in the base's /etc/selinux/config. `None`: no file, or
    /// no line naming a mode.
    pub configured: Option<SelinuxMode>,
    /// `SELINUXTYPE=` in the same file. `None` when absent.
    pub policy_type: Option<String>,
    /// Every `selinux=` and `enforcing=` in the `kargs` of the base's
    /// /usr/lib/bootc/kargs.d/*.toml, any architecture, in file order.
    pub kernel_args: Vec<String>,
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
    /// The module inventory every carried module's name is checked
    /// against (decision 19), by name: each name whose copy in effect is at
    /// a local priority, permissive domains and the generated
    /// `extra_varrun` and `extra_binsbin` included, and each name in
    /// `modules/disabled/`, at whatever priority.
    pub modules: BTreeMap<String, BaseModule>,
}

/// One entry of the base's module inventory.
pub enum BaseModule {
    /// In effect at a local priority: the SHA-256 of that copy's
    /// decompressed CIL.
    Local(CilDigest),
    /// Turned off with `semodule -d`; installing the name keeps it off
    /// (§ 3).
    Disabled,
}

pub struct PortLabelKey {
    pub protocol: String,
    pub port: String,
    pub label_type: String,
}
```

The inventory is the one rule for module names, stated here once. A name in it collides with a carried module, because `semodule -i` at 400 replaces a copy there, sits under one above it, overrides one in effect below it, or stays turned off. An enabled name the base holds only at 100 or 200, or only in a local copy shadowed by one of those, is left out: the carried copy at 400 is above it in the image, as the host's local copy was above the host's packaged one. A name the base turned off stays in at any priority.

The module CIL is read as bytes and decompressed by the scan: no tool in the base beyond coreutils is assumed. On the three measured bases this is two booleans, one name or none, no kernel argument, and about 30 `subs_dist` lines: under 2 KB.

### 6.3 Host policy

`SelinuxSection` changes:

```rust
pub struct SelinuxSection {
    /// Was `mode: String` (getenforce's output).
    pub mode: SelinuxModes,
    /// Was `Vec<String>` of names. Each module whose copy in effect is at
    /// a local priority, permissive domains included (decision 20).
    pub custom_modules: Vec<LocalModule>,
    /// A fleet's modules whose CIL differs between hosts. Empty for a host.
    pub module_conflicts: Vec<SelinuxModuleConflict>,
    // disabled_modules, boolean_overrides, boolean_conflicts,
    // fcontext_rules, fcontext_source, port_labels: unchanged types;
    // port_labels now read from ports.local (decision 18).
    // fips_mode is now Option<bool>: null when the section or the fleet
    // aggregate did not collect it, and the reports say "not read", never
    // "off". On a single host the collector records false when
    // /proc/sys/crypto/fips_enabled does not exist, and null with a scan
    // warning when reading it fails for any other reason.
}

/// A module name libsemanage accepts (`is_module_name`). Deserializes only
/// from a name that passes, so no other reaches a file name or a command.
#[serde(try_from = "String")]
pub struct ModuleName(String);

pub struct LocalModule {
    pub name: ModuleName,
    /// Its decompressed CIL from the policy store, after redaction.
    pub cil: String,
    /// Whether redaction changed `cil` (decision 26).
    pub redacted: bool,
    pub aggregate: Option<AggregatePrevalence>,
}

impl LocalModule {
    /// `Some(T)` for the module `semanage permissive -a T` writes
    /// (decision 20).
    pub fn permissive_type(&self) -> Option<&str>;
    /// What its `typepermissive` statements establish without evaluating
    /// CIL (§ 7.3).
    pub fn permissive_effects(&self) -> PermissiveEffects<'_>;
}

pub struct PermissiveEffects<'a> {
    /// The types top-level `typepermissive` statements name, in text order.
    pub types: Vec<&'a str>,
    /// A `typepermissive` sits inside another statement (`block`, `in`,
    /// `macro`, `optional` and the rest), where the name may be scoped, so
    /// the domain it makes permissive was not resolved.
    pub unresolved: bool,
}

pub struct SelinuxModuleConflict {
    pub name: ModuleName,
    /// One entry per distinct CIL.
    pub variants: Vec<ModuleVariant>,
}

pub struct ModuleVariant {
    /// SHA-256 of the variant's CIL.
    pub digest: CilDigest,
    /// The hosts holding it, sorted.
    pub hosts: Vec<String>,
}
```

**Collection.** `collect_custom_modules` keeps its store walk and its warnings, and widens the walk to every priority directory, so it can choose each name's copy in effect (§ 3) before anything else: a name in `modules/disabled/` goes to `disabled_modules` as today (decision 21); otherwise the highest-priority copy is in effect, and only when that copy is at a local priority, and not generated, is the module recorded. A local copy below the one in effect does nothing on the host, so it is not carried and is a scan warning naming the module and both priorities, which the audit report lists. The recorded module's `cil` is read through `PolicyStore::join`, decompressed when the file starts with the bzip2 magic. A module over the read cap, whose file cannot be read, or whose name fails `is_module_name` is not recorded and is a scan warning naming the module (escaped), never the store's path. When the inventory is not read in full (`modules/`, a priority directory or `disabled/` that cannot be read, a `disabled/` the listing named that is then gone, or an entry of `modules/` libsemanage would not read as a priority, which is any but `disabled`, a hidden name, or `001` to `999` as its `%03u` writes them), or not from one store generation (the store's `commit_num`, which libsemanage rewrites at every commit, missing, unreadable, or different after the walk from before it; no lock is taken), which copy of a module is in effect is not known, so no custom module is recorded, a scan warning says they were withheld, and `selinux.module_inventory` is `incomplete`; the names in a `disabled/` that was read are still recorded. The base's inventory (§ 6.2) comes from the same function without the generated filter, its disabled names kept as `BaseModule::Disabled`. `collect_port_labels` reads `ports.local` (`portcon <protocol> <port or low-high> <context>` lines); an unreadable file is a scan warning, an absent one means none. The `chroot semanage port -l -C` call and `parse_semanage_ports` go.

**Redaction.** The classifier in `render/mod.rs` gains: `mode`, exempt (enums, booleans, host names, a policy type name); `custom_modules[].name`, exempt (module names, as today); `cil`, **scrubbed by the file-content pass**: `redact()` runs `scan_and_redact_scrubbed_field` over each module's text keyed by `selinux/modules/<name>.cil`, as it does over `config.files[].content`, and sets `redacted` when that pass changed the text, by a numbered token or by the URL credential mask `[REDACTED]`; `redacted`, exempt; `module_conflicts`, exempt (module names, digests, host names); `baseline.selinux`, exempt (read from the base image, not the host). One function, `module_is_redacted`, answers for staging and for the render: `redacted`, or a CIL that holds either placeholder form, which covers a snapshot redacted elsewhere. A redacted module is not staged and not loaded (§ 7.2): a placeholder is not policy, and `[REDACTED]` inside a `filecon` path is still a valid regex.

**Fleet.** `merge_selinux_sections` builds `SelinuxModes::Fleet` from every host's facts in place of `most_prevalent_scalar` on `mode`, and merges modules by name and CIL digest (decision 27), as `merge_selinux_booleans` merges booleans: every input's `custom_modules` (one host, or its aggregate's hosts) and every input's `module_conflicts` variants feed one map of name to digest to hosts; a name with one digest is a module, carried, with its hosts; a name with more is a conflict with every variant. `merge(merge(A, B), C)` therefore equals the direct merge of the three. `redacted` holds for a merged module when it held on any input. A host whose inventory is `incomplete` holds modules nobody read, so another host's copy of a name may hide a conflict: when any input is incomplete, the fleet carries no custom module and no conflict, and `module_inventory` is `fleet_incomplete` with the hosts not read in full and every name withheld, each input's own included, so a merge again withholds what the direct merge withholds. The aggregate has one warning naming those hosts and modules, replaced at each merge. The base facts come from the aggregate's one baseline input (the approved spec's proposal K).

### 6.4 Schema

One change with the approved spec's schema 37, since both land in 0.9.1-beta.1: `SCHEMA_VERSION` goes from 36 to 37 once. **Added:** `baseline.selinux` (required with `baseline`), `selinux.module_conflicts`. **Changed:** `selinux.mode` from a string to `SelinuxModes`; `selinux.custom_modules` from names to `LocalModule`, which now includes permissive domains. `ImageMode` (§ 7.1) is a render type and never persists. The approved spec's `**Breaking:**` changelog line gains: the snapshot records the mode a host boots with and the text of its local policy modules; re-scan.

## 7. Render

### 7.1 Image mode

```rust
/// The image's SELinux mode. Decided once from the snapshot and the base;
/// read by the Containerfile, audit report, HTML report and README.
pub enum ImageMode {
    /// No host's mode was read: the image keeps the base's `SELINUX=` and
    /// nothing is written (decision 23).
    KeepBase,
    /// Every host whose mode was read boots enforcing.
    Enforcing,
    /// A host boots permissive, and none boots disabled.
    Permissive,
    /// A host boots disabled. The image boots permissive and the comment
    /// carries the relabel paragraph.
    PermissiveAfterDisabled,
}
```

No host read gives `KeepBase`, or `Permissive` on a base configured disabled. `SELINUX=disabled` has no variant, so no render path can write it (decision 15). The `sed` is written when the variant is not `KeepBase` and its word differs from `baseline.selinux.configured`; with no `baseline`, the base is taken to be enforcing; with a `baseline` whose `configured` is `None`, the C comment replaces the `sed`. When `baseline.selinux.kernel_args` is not empty, one comment names them and says they decide the mode on every host this image installs, whatever the config line says.

**Kernel arguments.** A `KARGS_SELINUX_NAMES` list (`selinux`, `enforcing`, `autorelabel`) beside `KARGS_BOOTLOADER_NAMES` in `render/safety.rs`, filtered in `operator_kargs`, so these are neither carried, owed nor counted as unwritable (decision 16).

### 7.2 The policy `RUN`

Order, each part only when it has something to say. The mode `sed` (§ 7.1) is its own `RUN` line ahead of the policy block, so deleting that one line, as the teaching comment says, leaves a valid Containerfile; it costs one layer only when a `sed` is written. The policy `RUN` then holds:

1. (The `sed` above, not part of the policy `RUN`.)
2. `semodule -i` naming each carried module file, then `rm -rf` of the copied directory: a later line may use a type a module defines.
3. One `setsebool -P` (approved § 7.7).
4. Equivalences, the render's `/srv` one first, then the host's in store order.
5. Label rules, all of the host's, in store order (decision 10).
6. `semanage port -a`, in store order.
7. `semanage permissive -a`, one per domain (decision 20): last, because a domain can come from a module.

**Modules.** Each carried module is the copy in effect on the host (§ 6.3), so plain `semodule -i` installs it at 400, where it is in effect in the image too: above the base's own copies at 100 and 200; any name in the base's inventory (§ 6.2) is caught by decision 19 first. This is read from libsemanage's selection rule, not measured. Module files are staged by both export paths at `selinux/modules/<name>.cil` and copied by one `COPY selinux/modules/ /tmp/selinux-modules/` directly before the `RUN`. A module that is not carried (a name in the base's inventory with different CIL, a name the base turned off, a fleet conflict, `module_is_redacted`) is not staged, and gets one comment line naming it and why, and an audit row; for the last, the comment says `semodule -c -E <name>` on the host writes it. Two carried names that differ only in case would stage one file on a case-insensitive filesystem, so staging refuses to overwrite and stops the export with an error naming both modules. Disabled modules keep today's lines (decision 21).

**Command safety** (decision 11). Every comment line goes through `join_lines`, which escapes what could end a comment, so host names, module names and types in comments are inert. A host-derived token in an instruction is checked, never escaped (`containerfile-value-quoting.md`), at render, where an imported snapshot passes as well as a collected one:

| Token | Written as | Check |
|---|---|---|
| Module name | file name, unquoted | `ModuleName`, at deserialization |
| Permissive type | `semanage permissive -a T` | the CIL name rule `is_boolean_name` checks, shared as one CIL-name check; a module failing it is not a permissive domain and loads with `semodule -i` |
| Boolean name | `setsebool -P` | `is_boolean_name` |
| Port protocol, port, type | `semanage port -a` | `port_label_renders` |
| Label spec, equivalence operands | single-quoted, literal path | `spec_fault`, `equivalence_operand_fault` |
| Context type, user, level | unquoted | `bare_token_fault` |

A refused value is one `# FIXME` line naming the kind and the value as a Rust string literal, and never a command; the first two checks are new, the rest are today's.

**Hazards** (decision 6). The known equivalence subjects are the base's `subs` and `subs_dist`, the host's carried equivalences, and the render's `/srv` one; with no `baseline`, the host's alone.

- **(1)** Any carried equivalence whose subject the base already maps to another target. The render's own `/var/srv = /srv` is added when `baseline.paths` says `/srv` is a link to `/var/srv` and the host has a `/srv` rule, and is the common case. If the base maps the subject to the same target, nothing is written. If it maps it elsewhere, the line becomes:
  ```dockerfile
  # /var/srv follows /opt in this base, so the /srv equivalence is not added:
  # adding it would replace that mapping without an error. Decide which one
  # /var/srv should follow and add it with semanage fcontext -a -e.
  ```
- **(2)** A label rule whose spec starts with a known subject `S` followed by the end of the spec or any character other than a letter, digit, `_` or `-`: `S`, `S(/.*)?`, `S(/.*)?$`, `S/www(/.*)?`, `S.d`. Lookup rewrites a path under `S` before matching, so such a rule either is refused by `semanage` or is stored and never applies; refusing all of them is simpler than telling the two apart, and the comment is the same:
  ```dockerfile
  # '/var/srv(/.*)?' httpd_sys_content_t is not added: this image labels
  # /var/srv like /srv, so the rule would never apply. Write it for the
  # same path under /srv instead.
  ```

**Base label rules** (decision 10). When the base holds a local label rule and the host has one to carry, one comment above the label rules:

```dockerfile
# This base has local file contexts of its own. Where one of them and a rule
# below match the same path, which wins was not planned; check with
# matchpathcon.
```

Each hazard, each base-held setting left out and the base's own label rules are an audit row.

### 7.3 Teaching comments

Above the `COPY` and `RUN`, in this order. Within the voice rules; the builder may tighten the wording (§ 11).

**Permissive host:**

```dockerfile
# SELinux mode: the source host booted permissive, so this image does too.
# Enforcing is the default on RHEL and Fedora. Permissive logs what SELinux
# would deny and allows it, so an application that needs a denied access
# keeps working. To return to enforcing, run the workload on this image and
# list its denials with `ausearch -m AVC -ts boot` (audit package).
# Fix each with a boolean, a file
# context or a policy module, then delete the sed line below and rebuild.
# That reaches only hosts that have not edited their own /etc/selinux/config
# or set enforcing=0 themselves, so check getenforce after the reboot.
```

Denials are listed with `ausearch` only: with auditd running, AVC records never reach the journal on either base (measured 2026-12-06), so a `journalctl` alternative would find nothing.

When the host's mode came from a kernel argument, one more sentence: "The host set enforcing=0 on its kernel command line; this image does not carry it."

**Disabled host**, replacing the first sentence:

```dockerfile
# SELinux mode: the source host booted with SELinux disabled. This image
# boots permissive instead. Never set it to disabled: bootc then stores the
# image's own files without labels, and a host cannot relabel /usr.
# Files written while SELinux was off have no label, or the wrong one
# (default_t). Relabel data you bring from that host, under /var or restored
# from backup, while this image runs permissive: restorecon -RF /var, or
# only the restored paths. Touching /.autorelabel does not work here; the
# root filesystem is read-only. The longer the host ran disabled, the more
# there is to relabel, and returning to enforcing may not be practical.
```

followed by the permissive paragraph from "Enforcing is the default".

When the base image's kargs.d sets an SELinux kernel argument, the permissive paragraph says what the image's config sets and that the base's kernel argument can override it, and the disabled paragraph says to check `getenforce` before relabeling. Base kernel arguments are still left alone (decision 14). A fleet names the hosts in one line: "Hosts that booted permissive: web1, web2."

**Local policy** (the approved spec's § 7.7 paragraph, without the script sentence), then the `/srv` sentence when that equivalence is written, then one sentence per permissive domain list:

```dockerfile
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
```

A carried module whose `permissive_effects` names types gets one more sentence: "Module myapp also makes sshd_t permissive." One with `unresolved` set gets: "Module myapp has typepermissive statements inside other statements; which domains they make permissive was not worked out, so read them." Either way the module is carried as it is. The report reads the module's own text and stops there: only a top-level `typepermissive` names its domain directly, a nested one may name a scoped type such as `healthd.process`, and a `call` to a macro defined outside the module is not followed. inspectah does not evaluate CIL. A fleet's permissive domains and these modules name their hosts in the audit report.

### 7.4 Elsewhere

- **Audit report:** the Mode row gives the booted mode, how it was set (config, kernel argument) and the image's mode; a row when `running` differs from `booted`; a row for mode not read (in a fleet, naming the hosts), another policy type, a left-out `autorelabel`, a base with no `SELINUX=` line, the base's own SELinux kernel arguments, the base's own label rules, each hazard, each base-held setting left out (by name), each module not carried, each carried module that makes a type permissive or whose permissive effects were not resolved; in a fleet, the hosts by booted mode and each permissive domain's hosts. A local module copy not in effect on the host is a scan warning, listed with the others. With no SELinux section in the scan, a base configured disabled still gets a "Mode not read" row for the permissive correction. A fleet permissive domain gets a hosts row, including one the base already holds; a single host gets none for a domain the base holds.
- **HTML report:** shows the booted mode where it shows `getenforce`'s string today.
- **README:** the `--enforce-container-sigpolicy` branch goes (decision 25).
- **Refine:** no new control. The Containerfile and audit views show the new output.

### 7.5 Before and after

**Gate B RHEL 10.2 export** (host enforcing, no SELinux kernel arguments). Before, lines 345 to 393: the header; the module FIXME and its four instruction lines for `permissive_rhcd_t`; a count comment and four `RUN setsebool -P`; a 6-line count paragraph; the 8-line `dnf install policycoreutils-python-utils` and its 2-line comment; a 5-line replay paragraph; a 4-line equivalence paragraph; two guarded `semanage fcontext` `RUN` lines of 4 and 7 lines; a port comment and `RUN semanage port`: 49 lines, 8 layers. The approved spec alone makes it about 14 lines, 2 layers and a 75-line script.

After, as a 10.3 base renders it (the 10.3 base has `semanage` and both virt booleans, and no permissive `rhcd_t`):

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

15 lines, 1 layer, no script. A real 10.2 base already holds `permissive_rhcd_t` (10.2's `rhc` package adds it in `%post`), so on 10.2 the `rhcd_t` sentences and the last line are absent: 12 lines, still 1 layer. The gate B golden in the repo is that 10.2 record: the whole Containerfile is 232 lines and 27 layers, against the approved spec's 237 and 28.

**Stock no-drift RHEL 10.2 host.** Before, lines 91 to 99: the header, the module FIXME with its four instruction lines for `permissive_rhcd_t`, a count comment, `RUN setsebool -P virt_use_nfs on` and `RUN setsebool -P virt_sandbox_use_all_caps on`: 9 lines, 2 layers. After:

```dockerfile
# === Security & Access Control ===
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
RUN semanage permissive -a rhcd_t
```

4 lines, 1 layer, as a 10.3 base renders it. On a real 10.2 base nothing renders, since it already holds `permissive_rhcd_t`. On a RHEL 9 base the install line also gains `policycoreutils-python-utils`.

## 8. Code that goes and comes

| Where | Goes | Comes |
|---|---|---|
| `render/selinux.rs` | `FCONTEXT_SCRIPT`, `FCONTEXT_SCRIPT_IN_IMAGE`, `FCONTEXT_SCRIPT_HEADER`, `write_fcontext_script` and the script generator; the rest the approved spec § 8 removes | The policy `RUN` builder, `ImageMode`, the hazard decisions, the base subtraction |
| `render/containerfile.rs` | The per-line SELinux block and the module FIXME | The `COPY` and one `RUN` from `render/selinux.rs` |
| `render/safety.rs`, `render/configtree.rs` | | `KARGS_SELINUX_NAMES` and its filter |
| `render/readme.rs` | The `--enforce-container-sigpolicy` branch | |
| `core/types/selinux.rs` | | `ModuleName`, `LocalModule::permissive_type` and `permissive_effects`, `module_is_redacted`, the shared CIL-name check |
| `collect/inspectors/selinux.rs` | `collect_port_labels`' `chroot semanage`, `PORT_RE`, `parse_semanage_ports`; `collect_selinux_mode` as a string | Mode facts and the config parser, the module-in-effect choice, CIL reads, the `ports.local` parser |
| `collect/src/baseline.rs` | | `BaseSelinux` extraction, through the same config parser and module choice |
| `core/aggregate/merge.rs` | `most_prevalent_scalar` on `mode`; `dedup_strings` on modules | Fleet mode, module merge by name and digest |
| Both export paths | `selinux/apply-file-contexts.sh` | `selinux/modules/*.cil` |

A bzip2 decoder becomes a dependency of `collect`: every store module is compressed, and neither the host nor the base is assumed to have `bzcat`.

## 9. Tests

Output contract, never plan internals; table-driven where cases share a template; every "nothing" row asserts the absence of what neighbouring rows render.

### 9.1 Output contract

- **Mode table.** One row per (config, `selinux=`, `enforcing=`, `getenforce`, base `SELINUX=`): the Containerfile's mode lines, the kargs.d file, and the audit rows. Enforcing everywhere: nothing. Config permissive: `sed` and the permissive paragraph. Config enforcing with `enforcing=0`: `sed`, the kernel-argument sentence, `enforcing=0` absent from kargs.d. `selinux=0` with config enforcing, and config disabled: `sed` to permissive and the relabel paragraph. Config enforcing, running permissive: nothing, one audit row. Host enforcing on a base configured permissive: `sed` to enforcing. Nothing readable, crossed with a base configured enforcing, permissive, disabled, with no `SELINUX=` line, and with no `baseline`: nothing except on the disabled base (`sed` to permissive), and the not-read row each time. A read host on a base with no `SELINUX=` line: no `sed`, the comment and its row. A base kargs.d with `enforcing=1`: its comment and row, for an enforcing host too.
- **Config parsing**, host and base by the same parser: `SELINUX=permissive # for now`, `SELINUX=Permissive`, `SELINUX= permissive`, a `SELINUX=bogus` line before a `SELINUX=permissive` one: each permissive, and with `getenforce` `Enforcing` still booted permissive. ` SELINUX=permissive` (leading blank) and no line: `None` and the warning.
- **Never disabled.** Over every fixture and a property test over generated snapshots: no output file of either export contains `SELINUX=disabled`, and no kargs.d file contains `selinux=`, `enforcing=` or `autorelabel`; `quiet foo=1 selinux=0 enforcing=0 autorelabel=1` yields `kargs = ["foo=1"]`, nothing owed, nothing unwritable.
- **Base subtraction**, one row per kind of decision 19: held renders nothing and an audit row; differing renders the line. A module whose name is in the base's inventory with different CIL: comment, no `semodule` line, no staged file; the same when the base's module of that name is a permissive domain and the host's is not, and the other way round. A base whose generated `extra_varrun` is at 400 and a host whose own `extra_varrun` is in effect at 500: comment, no staged file, no `semodule` line. A base with `myapp` at 200 and in `modules/disabled/`, and a host with `myapp` in effect at 400: the same, the comment saying the base turned it off. Label rules held by the base are written; a base with any local label rule adds its comment.
- **Module in effect**, over a store fixture: a local copy at 150 under a packaged copy at 200, and one at 300 under one at 400: only the copy in effect is recorded, each shadowed one a warning; a name in `disabled/` is not recorded; a local copy at 500 over a packaged one is recorded. The same fixture read as a base: the generated `extra_varrun` at 400 is `Local`, a name in `disabled/` is `Disabled`, an enabled name only at 200 is absent.
- **Permissive recognition.** `permissive_x` with `(typepermissive x)`, with a trailing newline and surrounding spaces: `semanage permissive -a x`. `myperm` with the same content, and `permissive_x` with a second statement: `semodule -i` under their own names, with the "also makes x permissive" sentence and row. A module whose only `typepermissive` sits inside a `block`: loaded, the not-resolved sentence and row, and no type named. Compressed and plain store files.
- **Hazards.** Base `subs` maps `/var/srv` to `/opt`: the hazard (1) comment, no `-a -e`, the `/srv` label rules still written; the same for a host equivalence whose subject `subs_dist` maps elsewhere. `subs_dist` already has `/var/srv /srv`: no equivalence line. Rules on `/var/srv`, `/var/srv(/.*)?`, `/var/srv(/.*)?$`, `/var/srv/www(/.*)?` and `/var/srv.d`: the hazard (2) comment each. A rule on `/var/srvx`: written. With no `baseline`, a host equivalence `/data2 = /data` and a rule on `/data2(/.*)?`: the hazard (2) comment.
- **Modules.** The staged `selinux/modules/<name>.cil` equals the snapshot's CIL in the CLI tarball and refine's download; the `semodule -i` line names each file in name order and precedes `setsebool`. A module redacted by a numbered token, one redacted only by the URL mask `[REDACTED]`, and an imported snapshot whose CIL holds either form with `redacted` false: none staged or loaded, each with its comment.
- **Hostile values.** A snapshot whose module name holds `;`, a space, `/` or a newline does not load. A boolean name, port type, context type, label spec and equivalence operand each holding `; touch /pwned`, `$(id)`, a quote or a newline: one FIXME line, and the value in no instruction line. A host name with a newline in a fleet's hosts line stays one comment line.
- **Order and grouping.** A fixture with every part: one `COPY`, one `RUN`, parts in § 7.2's order. No fixture's Containerfile contains `apply-file-contexts`, `semanage fcontext -l`, `semanage fcontext -d` or `||`.
- **Ports.** `ports.local` with a tcp port, a udp port and a range parses to three labels, on a mocked host with no `semanage`; an unreadable file is one warning naming no path.
- **Fleet.** Three hosts, enforcing, permissive and disabled: the relabel paragraph and the hosts line; the audit report names each host's mode. Two hosts with one module name and different CIL: the conflict FIXME naming both sides, no staged file. A permissive domain on one host of two: written, the audit row names that host. An aggregate merged again keeps every host's mode. `merge(merge(A, B), C)` equals the direct merge of A, B and C, where A and B hold one module name with different CIL and C holds either variant, or a third; and where A and B agree and C differs.
- **Schema.** Version 37 round-trips `SelinuxModes` in both variants, `LocalModule` and `ModuleVariant`; a 37 snapshot whose `baseline` lacks `selinux` is refused.
- **Base facts.** No `/etc/selinux/config` in the base, and one without `SELINUX=`: `configured` `None` and the rest read. A module that fails to decompress: no `baseline` at all.
- **Redaction.** A sentinel credential in a module's CIL is absent from every file of both exports and from refine's view; the classifier match stays exhaustive.
- **README.** No fixture's README contains `--enforce-container-sigpolicy`.
- **Base unknown.** No subtraction, no hazard (1), hazard (2) against the host's equivalences, the base taken as enforcing.

No stub-`semanage` shell tests remain: no rendered script decides anything at build time.

### 9.2 Real base, no build

With `podman run --network none` in `rhel10/rhel-bootc:latest`, and in `rhel9/rhel-bootc:latest` after installing `policycoreutils-python-utils` from the UBI 9 repositories: the gate B policy `RUN` exits 0 and `matchpathcon /var/srv/www/x` gives `httpd_sys_content_t`; a CIL read from a package-mode host's store (driftify's `myapp`) installs with `semodule -i` and `semodule -l` lists it, and a module also installed at 200 is the one in effect after `semodule -i` at 400 (settles § 7.2's read-only claim), and one turned off with `semodule -d` is still listed disabled after `semodule -i` (settles § 3's disabled-state claim); the `sed` leaves `SELINUX=permissive` and `SELINUXTYPE=targeted`; `semanage permissive -a rhcd_t` on the 10.3 base, which ships `rhc`, leaves `permissive_rhcd_t` and `semanage permissive -l` lists `rhcd_t` as customized. The base-fact extraction on 9.8, 9.9 and 10.3 gives § 3's store contents.

### 9.3 Real build and boot

On the RHEL 9 and 10 VMs: a host set permissive in its config, scanned, built and installed with `bootc install to-existing-root`, boots with `getenforce` `Permissive`, and both denial commands of the comment show an AVC from a planted denial; deleting the `sed` line and switching gives `Enforcing`, and on a host whose `/etc/selinux/config` was edited locally stays `Permissive`, as the comment says. A host booted with `selinux=0`: after install, files that were on the old root filesystem read `default_t` (`bootc install to-existing-root` labels them so), files written after the install or on another filesystem read `unlabeled_t`, both until `restorecon -RF` and correct labels after, and `/.autorelabel` cannot be created. A ports-only RHEL 9 host without `semanage` reports its port label. These settle the source-read rows of § 3 before the comments ship.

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

**Docs.** The build how-to's SELinux part: the image mode, the teaching paragraphs, the relabel steps, carried modules and permissive domains, what the base already holds, the two hazard comments, and the base label rule comment. The output-artifacts reference: `selinux/modules/` in, `selinux/apply-file-contexts.sh` out. `process-docs/skills/selinux-policy-store.md`: `ports.local`, the CIL read and decompression, choosing the module copy in effect, permissive recognition, the base store and its kargs.d.

**CHANGELOG `[Unreleased]`.** The schema 37 `**Breaking:**` line as § 6.4 extends it. Added: hand-built SELinux policy modules and permissive domains are carried into the image. Changed: an image from a host that was not enforcing boots permissive, with instructions for returning to enforcing; SELinux settings the base image already has are not written, except file-context label rules; the SELinux section is plain lines in one policy `RUN`, with the mode `sed` on its own `RUN` line. The `[Unreleased]` entry for the script describes something that never shipped, so it is rewritten to this end state and no entry says the script is gone (Mark Russell, 2026-12-05). Fixed: port labels are read on hosts without `semanage`; the kernel arguments file no longer copies `selinux=0` or `enforcing=0`.

**Left to the builder:** how the base reads are grouped into `podman exec` calls and how the CIL bytes leave the container; the bzip2 crate (justified per the dependency rule); the CIL read cap, as a named constant; exact comment wording within the voice rules; the HTML report's presentation; where `kernel_args` lives so `collect` can reach it.

## 12. Follow-ups

1. **`--enforce-container-sigpolicy`** (decision 25): whether the README should recommend it, on what condition. It has nothing to do with SELinux.
2. **`--in-place` input.** A host that ran permissive has edited `/etc/selinux/config`, so on the merge path its own file wins and the image's `sed` does not arrive; only a kernel argument would override it. Whether PR #2586's install-time relabel of the kept `/var` reads the image's config or the merged host's is not traced.
3. **A support statement** on SELinux-disabled bootc images, before inspectah states a support position. This spec states none.
4. **Fleet SELinux mode by majority of hosts**, with an override in refine, replacing the any-host-non-enforcing rule of decision 17 (Mark Russell, 2026-12-05).

## 13. Strongest case against

- **Permissive is a quiet long-term state.** It allows every denial, so label debt grows in `/var` with nothing failing, and every rebuild carries it forward. A host that later edits its config stops taking the image's line, so "return to enforcing later" may never happen, and a learning tool that writes `SELINUX=permissive` teaches it as a normal end state. For redeployed servers with no carried `/var`, enforcing with a loud comment breaks in testing, where breakage belongs.
- **A snapshot of the base is not the base.** `:latest` moves (the approved spec's decision 2 puts that on the user). A base that drops a setting this render left out because the base held it (`container-selinux` stops setting `virt_use_nfs`) loses it silently. A base that adds an equivalence on `/var/srv` after the scan has it silently replaced by `-a -e`, and one that adds local label rules gets no precedence comment. `verify-base.sh` checks none of these.
- **Carried modules age.** A module built against the host's policy can fail against a newer base's, at build time, which is loud but blocks the whole image on one module; or it can load and grant access the newer policy confines differently. `audit2allow` output from years ago is the common case.
- **The relabel and denial guidance is read, not run.** The `/.autorelabel` failure, `restorecon -RF /var` on a bootc host, and both denial commands come from source and file reads; the 10.2 base has no `audit` package, so `ausearch` works only when the host's install list brings it.
- **Label rule precedence on a base with local rules is not planned.** Decision 10 states it in a comment rather than solving it. No RHEL base has a local label rule today; a base that adds one makes overlapping carried rules a review item the render only flags.

**Evidence that would change this design:**

- A booted run showing that PR #2586's relabel of preserved `/var`, or a first-boot `restorecon`, leaves no `unlabeled_t` content: then permissive buys nothing on the in-place path either, and decision 1 could become per use case.
- A Red Hat statement that permissive bootc images are unsupported or discouraged in production.
- A base minor release that changes `booleans.local`, `file_contexts.local`, `subs` or `subs_dist`: that would argue for a `verify-base.sh` check of the facts § 7.2 relied on.
- A carried module failing against a newer base on a real host: that would argue for commenting modules rather than loading them, or for a per-module audit row with the policy version it was built against.
