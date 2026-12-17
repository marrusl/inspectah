use inspectah_core::cmdline::{BootEnforcing, boot_enforcing, last_kernel_switch};
use inspectah_core::selinux_config::{SelinuxConfig, parse_selinux_config};
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::executor::read_capped;
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::Disposition;
use inspectah_core::types::completeness::{InspectorId, SectionData, SourceSystemKind};
use inspectah_core::types::selinux::{
    DisabledModule, FcontextFileType, FcontextRule, FcontextSource, HostSelinuxMode, LocalModule,
    MAX_MODULE_CIL_BYTES, ModuleInventory, ModuleName, ModuleOrigin, SelinuxBoolean,
    SelinuxContext, SelinuxMode, SelinuxModes, SelinuxPortLabel, SelinuxSection, is_boolean_name,
};
use inspectah_core::types::warnings::Warning;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

/// The SELinux configuration file this inspector reads the configured
/// mode and the policy type from.
pub(crate) const SELINUX_CONFIG_PATH: &str = "/etc/selinux/config";

/// The files under `/etc` this section claims. The config inspector
/// records none of them on any branch: the image's mode comes from the
/// mode lines alone, never from the host's file (SELinux mode and policy
/// spec decisions 15 and 24).
pub(crate) const OWNED_ETC_FILES: &[&str] = &[SELINUX_CONFIG_PATH];

/// The SELinux configuration directory a policy store may live under,
/// `/etc/selinux/<type>/`, when `semanage.conf` sets `store-root` there
/// (every bootc image does).
const ETC_SELINUX_DIR: &str = "/etc/selinux/";

/// The subtrees of `/etc/selinux/<type>/` that hold the policy store and
/// its build output: `active/` (the store this section reads), `policy/`
/// (the compiled kernel policy) and `tmp/` (a transaction in progress).
const POLICY_STORE_SUBTREES: &[&str] = &["active", "policy", "tmp"];

/// The lock files libsemanage leaves directly in `/etc/selinux/<type>/`.
const POLICY_STORE_LOCKS: &[&str] = &["semanage.read.LOCK", "semanage.trans.LOCK"];

/// Whether `path` is part of an SELinux policy store under
/// `/etc/selinux/<type>/`: a file below `active/`, `policy/` or `tmp/`, or
/// a `semanage.*.LOCK` file. This section claims the store: it renders
/// the store's local content (modules, booleans, ports, file contexts) as
/// policy lines, and the config inspector records none of it on any
/// branch. ostree rewrites the store on every deployment (`semodule -N
/// --refresh` after the `/etc` merge), so on a bootc host `commit_num`,
/// and after a module-changing image `policy.kern` and `policy.<N>`,
/// always differ from `/usr/etc`; copied into an image they would
/// override its own policy until the next refresh. `/etc/selinux/config`
/// is claimed by name ([`OWNED_ETC_FILES`]); `semanage.conf` and the
/// `contexts/` tree are not part of the store.
pub(crate) fn is_policy_store_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(ETC_SELINUX_DIR) else {
        return false;
    };
    let mut parts = rest.splitn(3, '/');
    let (Some(policy_type), Some(entry)) = (parts.next(), parts.next()) else {
        return false;
    };
    if policy_type.is_empty() {
        return false;
    }
    match parts.next() {
        Some(below) => !below.is_empty() && POLICY_STORE_SUBTREES.contains(&entry),
        None => POLICY_STORE_LOCKS.contains(&entry),
    }
}

/// The kernel command line, whose `selinux=` (read by the kernel) and
/// `enforcing=` (read by the policy loader) override the configured mode
/// at boot.
const PROC_CMDLINE_PATH: &str = "/proc/cmdline";

/// The policy type the store and file contexts are read under when the
/// config names none it can use: the one every RHEL and Fedora host runs.
pub(crate) const DEFAULT_POLICY_TYPE: &str = "targeted";

/// Regex for parsing `semanage boolean -l -C` output lines:
///   name  (running , persistent)  description
static BOOL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+)\s+\((\w+)\s*,\s*(\w+)\)").unwrap());

/// Splits a `semanage fcontext -l -C` table row into columns. Column gaps
/// are never a single space; path regexes can contain one.
static FCONTEXT_TABLE_SPLIT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" {2,}").unwrap());

/// Matches a `semanage fcontext -l -C` equivalence row: `subject = labeled_like`.
static FCONTEXT_EQUIV_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+) = (\S+)$").unwrap());

/// Inspects SELinux/security state: mode, custom modules, boolean overrides,
/// fcontext rules, port labels, FIPS mode.
pub struct SelinuxInspector;

impl SelinuxInspector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SelinuxInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl Inspector for SelinuxInspector {
    fn id(&self) -> InspectorId {
        InspectorId::Selinux
    }

    fn applicable_to(&self) -> &[SourceSystemKind] {
        &[SourceSystemKind::PackageBased]
    }

    fn inspect(
        &self,
        ctx: &InspectionContext<'_>,
        _progress: &dyn ProgressSink,
    ) -> Result<InspectorOutput, InspectorError> {
        if ctx.rpm_state.is_none() {
            return Err(InspectorError::Failed {
                reason: "RPM prerequisite unavailable".into(),
            });
        }

        let exec = ctx.executor;
        let mut warnings: Vec<Warning> = Vec::new();
        let mut degraded_reasons: Vec<String> = Vec::new();

        let mut section = SelinuxSection::default();

        let config = read_selinux_config(exec, &mut warnings);
        let policy_type = config
            .policy_type
            .clone()
            .unwrap_or_else(|| DEFAULT_POLICY_TYPE.to_string());
        section.mode = SelinuxModes::Host(collect_selinux_mode(
            exec,
            config,
            &mut warnings,
            &mut degraded_reasons,
        ));
        let store = PolicyStore::active(exec, &policy_type);
        collect_custom_modules(exec, &mut section, &mut warnings, &store);
        collect_boolean_overrides(
            exec,
            &mut section,
            &mut warnings,
            &mut degraded_reasons,
            &store,
        );
        collect_fcontext_rules(exec, &mut section, &policy_type);
        collect_port_labels(exec, &mut section, &mut warnings, &store);
        collect_fips_mode(exec, &mut section, &mut warnings);

        let output = InspectorOutput {
            section: SectionData::Selinux(section),
            warnings,
            // The two collectors that emitted hints (audit rules, PAM
            // configs) moved to the config walker; nothing this inspector
            // still reads carries free text.
            redaction_hints: Vec::new(),
        };

        if degraded_reasons.is_empty() {
            Ok(output)
        } else {
            Err(InspectorError::Degraded {
                partial: Box::new(output),
                reason: degraded_reasons.join("; "),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// SELinux mode
// ---------------------------------------------------------------------------

/// The warning for a command line whose `enforcing=` text reads
/// differently in two places ([`BootEnforcing::Conflicting`]): two
/// arguments, or one argument and the policy loader's text match inside
/// another, such as `xenforcing=`. It names the key only: the command line
/// can hold anything.
const CONFLICTING_ENFORCING_WARNING: &str = "/proc/cmdline has enforcing= in more than one \
     place, reading differently, and RHEL releases differ on which one applies, so the scan \
     reads none. The boot mode is taken from SELINUX= in /etc/selinux/config, or the running \
     mode when that is not set.";

/// What decides the mode the host boots with: the configured mode and
/// policy type from `config`, the last `selinux=` and the first
/// `enforcing=` on `/proc/cmdline`, and the running mode from `getenforce`,
/// falling back to `/sys/fs/selinux/enforce`. `enforcing=` arguments that
/// disagree are read as none, with a warning.
fn collect_selinux_mode(
    exec: &dyn Executor,
    config: SelinuxConfig,
    warnings: &mut Vec<Warning>,
    degraded_reasons: &mut Vec<String>,
) -> HostSelinuxMode {
    let cmdline = exec.read_file(Path::new(PROC_CMDLINE_PATH)).ok();
    let kernel_enforcing = match cmdline.as_deref().map(boot_enforcing) {
        None => None,
        Some(BootEnforcing::Read(enforcing)) => enforcing,
        Some(BootEnforcing::Conflicting) => {
            warnings.push(selinux_warning(CONFLICTING_ENFORCING_WARNING.into()));
            None
        }
    };
    let running = running_mode(exec);
    if running.is_none() {
        degraded_reasons.push(
            "SELinux running mode not read: getenforce failed and sysfs not accessible".into(),
        );
    }
    HostSelinuxMode {
        configured: config.mode,
        policy_type: config.policy_type,
        kernel_selinux: cmdline
            .as_deref()
            .and_then(|cmdline| last_kernel_switch(cmdline, "selinux")),
        kernel_enforcing,
        running,
    }
}

/// The mode SELinux runs in now: `getenforce`'s word, or `1` or `0` in
/// `/sys/fs/selinux/enforce` when `getenforce` names none.
fn running_mode(exec: &dyn Executor) -> Option<SelinuxMode> {
    let res = exec.run("getenforce", &[]);
    if res.success()
        && let Some(mode) = SelinuxMode::from_word(res.stdout.trim())
    {
        return Some(mode);
    }
    match exec
        .read_file(Path::new("/sys/fs/selinux/enforce"))
        .ok()?
        .trim()
    {
        "1" => Some(SelinuxMode::Enforcing),
        "0" => Some(SelinuxMode::Permissive),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// SELinux config
// ---------------------------------------------------------------------------

/// `/etc/selinux/config`, read by the parser the base image's copy is read
/// with. A file that is not there sets nothing and warns of nothing; each
/// thing the parser cannot use is a warning that names the key.
fn read_selinux_config(exec: &dyn Executor, warnings: &mut Vec<Warning>) -> SelinuxConfig {
    let Ok(text) = exec.read_file(Path::new(SELINUX_CONFIG_PATH)) else {
        return SelinuxConfig::default();
    };
    let (config, config_warnings) = parse_selinux_config(&text);
    warnings.extend(
        config_warnings
            .iter()
            .map(|w| selinux_warning(w.to_string())),
    );
    config
}

// ---------------------------------------------------------------------------
// Policy store
// ---------------------------------------------------------------------------

/// libsemanage's configuration, which names the policy store's root.
pub(crate) const SEMANAGE_CONF: &str = "/etc/selinux/semanage.conf";

/// The policy store root libsemanage uses when `semanage.conf` sets no
/// `store-root`. Package-mode RHEL 9 and 10 hosts keep their modules and
/// local settings here, not under `/etc/selinux` (measured on RHEL 9.8 and
/// 10.2); a bootc image sets `store-root=/etc/selinux` instead.
pub(crate) const DEFAULT_STORE_ROOT: &str = "/var/lib/selinux";

/// The `semanage.conf` key that relocates the policy store.
const STORE_ROOT_KEY: &str = "store-root";

/// The active policy store: `<store-root>/<policy_type>/active`.
///
/// Both parts of its path come from configuration, `store-root` from
/// `semanage.conf` and the policy type from `/etc/selinux/config`, and a
/// value there runs to the end of its line, so the path can hold any text
/// an operator wrote after it, a credential note included. Warnings are
/// not redacted. The path is therefore used to reach the filesystem and
/// never written into a diagnostic: the type has no `Display`, and a
/// diagnostic names the store by [`PolicyStore::LABEL`].
struct PolicyStore {
    path: String,
}

impl PolicyStore {
    /// How a diagnostic names the store, whatever its configured path.
    const LABEL: &'static str =
        "the active policy store that /etc/selinux/semanage.conf and /etc/selinux/config select";

    /// The store for `policy_type`, with `store-root` read from
    /// `semanage.conf` by [`store_root_from_conf`].
    fn active(exec: &dyn Executor, policy_type: &str) -> Self {
        let root = exec
            .read_file(Path::new(SEMANAGE_CONF))
            .ok()
            .and_then(|content| store_root_from_conf(&content))
            .unwrap_or_else(|| DEFAULT_STORE_ROOT.to_string());
        Self {
            path: format!("{}/{policy_type}/active", root.trim_end_matches('/')),
        }
    }

    /// The store itself, for filesystem access only.
    fn root(&self) -> &Path {
        Path::new(&self.path)
    }

    /// `relative` inside the store, for filesystem access only.
    fn join(&self, relative: &str) -> std::path::PathBuf {
        Path::new(&self.path).join(relative)
    }
}

/// The `store-root` that `semanage.conf` sets, read as libsemanage's
/// lexer and parser read it (`libsemanage/src/conf-scan.l` and
/// `conf-parse.y`, SELinux 3.6), or `None` when it sets none.
///
/// - `#` starts a comment only where a keyword could start; inside a value
///   it is literal.
/// - Spaces and tabs around `=` are dropped. The value runs to the end of
///   its line: `<arg>.*[^"\n]` takes it unquoted, with surrounding
///   whitespace trimmed (`my_strdup`); `<arg>\".+\"` takes it quoted, from
///   the first `"` to the last on the line, with the two quotes stripped
///   (`my_qstrdup`). Flex picks the longer match, so a quoted value with
///   anything after its closing quote, a trailing space included, is read
///   unquoted and keeps its quotes.
/// - `""`, nothing after `=`, or an unquoted value whose last character
///   is a `"` is no value (neither argument rule matches it whole).
///   libsemanage refuses such a file outright; here it sets nothing.
/// - Each assignment replaces the one before (`parse_store_root_path`
///   frees the previous path), so the last one wins.
pub(crate) fn store_root_from_conf(text: &str) -> Option<String> {
    let mut root = None;
    for line in text.lines() {
        let line = line.trim_start_matches([' ', '\t']);
        let Some(rest) = line.strip_prefix(STORE_ROOT_KEY) else {
            continue;
        };
        let Some(arg) = rest.trim_start_matches([' ', '\t']).strip_prefix('=') else {
            continue;
        };
        let arg = arg.trim_start_matches([' ', '\t']);
        let value = match arg.strip_prefix('"').and_then(|a| a.strip_suffix('"')) {
            Some(inner) if !inner.is_empty() => inner,
            Some(_) => continue,
            None if arg.ends_with('"') => continue,
            None => arg.trim(),
        };
        if !value.is_empty() {
            root = Some(value.to_string());
        }
    }
    root
}

// ---------------------------------------------------------------------------
// Custom modules
// ---------------------------------------------------------------------------

/// The priority the distribution's base policy modules are installed at.
const BASE_POLICY_PRIORITY: u16 = 100;

/// The priority an RPM's `%selinux_modules_install` installs its modules
/// at. The package that ships the module carries it into the image.
const PACKAGED_MODULE_PRIORITY: u16 = 200;

/// The priority `semodule -i` installs at when given none.
const DEFAULT_LOCAL_PRIORITY: u16 = 400;

/// Modules selinux-policy generates itself at [`DEFAULT_LOCAL_PRIORITY`]:
/// `/usr/libexec/selinux/varrun-convert.sh` and `binsbin-convert.sh`
/// build them from the installed packages' file contexts, and the policy's
/// RPM macros rebuild them in every transaction, so an image has its own
/// (`rhel-bootc:10.3` carries `extra_varrun` at 400). At any other
/// priority the name is the administrator's module.
const POLICY_GENERATED_MODULES: [&str; 2] = ["extra_varrun", "extra_binsbin"];

/// The active store's generation marker: libsemanage writes the commit's
/// number to it in the sandbox it then renames over `active/`, at every
/// commit (`semanage_commit_sandbox` in `libsemanage/src/semanage_store.c`).
/// The same bytes before and after a walk of the store mean it read one
/// generation.
const COMMIT_NUM: &str = "commit_num";

/// The most of `commit_num` read. libsemanage writes a decimal `int`
/// (`"%d"`); the cap only bounds a file that is not one. The bytes are
/// compared, never parsed.
const MAX_COMMIT_NUM_BYTES: usize = 64;

/// The `modules/` entry where libsemanage records the modules turned off
/// with `semodule -d`: one empty file per module name, whatever its
/// priority.
pub(crate) const DISABLED_DIR: &str = "disabled";

/// The priorities libsemanage accepts (`PRIORITY_MIN` and `PRIORITY_MAX`
/// in `libsemanage/src/modules.c`, SELinux 3.6).
const MODULE_PRIORITIES: std::ops::RangeInclusive<u16> = 1..=999;

/// What libsemanage makes of an entry of a store's `modules/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModulesEntry {
    /// The directory of the module copies at this priority.
    Priority(u16),
    /// [`DISABLED_DIR`].
    Disabled,
    /// A name starting with `.`, which libsemanage's listing passes over.
    Hidden,
    /// Anything else. libsemanage never reads modules from it: it reads
    /// the name as a number and opens the directory [`priority_dir`]
    /// names, so `0400` reopens `400`, and whether its listing then
    /// succeeds depends on the name. inspectah does not follow that name
    /// by name: reading only `001` to `999` is its own conservative rule,
    /// and any other entry leaves the inventory not read in full.
    NotAPriority,
}

/// How libsemanage reads the `modules/` entry `name`. Its listing
/// (`semanage_direct_list_all` in `libsemanage/src/direct_api.c`) passes
/// over hidden names and `disabled`, reads every other name as a priority
/// from 1 to 999 (`semanage_string_to_priority`), and opens that priority's
/// directory at the name [`priority_dir`] gives it. So the directory it
/// reads a priority's modules from is always that name: `400`, and `050`
/// for 50. inspectah reads only those names as priorities; `50`, `0400`
/// and `000` are [`ModulesEntry::NotAPriority`]. For the host's store and
/// the base image's alike.
pub(crate) fn modules_entry(name: &str) -> ModulesEntry {
    if name == DISABLED_DIR {
        return ModulesEntry::Disabled;
    }
    if name.starts_with('.') {
        return ModulesEntry::Hidden;
    }
    match name.parse::<u16>() {
        Ok(priority) if MODULE_PRIORITIES.contains(&priority) && priority_dir(priority) == name => {
            ModulesEntry::Priority(priority)
        }
        _ => ModulesEntry::NotAPriority,
    }
}

/// The store directory, below `modules/`, of the module copies at
/// `priority`. libsemanage names it with three digits (`%03u`), so the
/// modules at priority 50 are in `050`. For the host's store and the base
/// image's alike.
pub(crate) fn priority_dir(priority: u16) -> String {
    format!("{priority:03}")
}

/// Whether `priority` is a local one: any but the base policy's and the
/// one packages install at. `semodule -i` uses 400; `semodule -X <n> -i`
/// can put a local module at any other.
pub(crate) fn is_local_priority(priority: u16) -> bool {
    priority != BASE_POLICY_PRIORITY && priority != PACKAGED_MODULE_PRIORITY
}

/// Whether the module `name` at `priority` is one selinux-policy
/// generates, not the administrator's.
fn is_policy_generated(priority: u16, name: &str) -> bool {
    priority == DEFAULT_LOCAL_PRIORITY && POLICY_GENERATED_MODULES.contains(&name)
}

/// Which copy of each module name is in effect in a policy store, and
/// which local copies are not.
///
/// libsemanage builds the policy from the highest-priority copy of each
/// name, and from no copy of a name listed in `modules/disabled/`
/// (`semanage_get_active_modules` in `libsemanage/src/semanage_store.c`).
/// A lower copy stays in the store and does nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ModulesInEffect {
    /// Each name not disabled, with the priority of its copy in effect, at
    /// any priority.
    pub in_effect: BTreeMap<String, u16>,
    /// Each copy at a local priority ([`is_local_priority`]) below its
    /// name's copy in effect: `(name, its priority, the priority in
    /// effect)`, in name and then priority order.
    pub shadowed: Vec<(String, u16, u16)>,
}

/// The copy in effect of each name among `entries`, the store's
/// `(priority, name)` pairs at every priority, with the names in
/// `modules/disabled/` taken out. For the host's store and the base
/// image's alike.
pub(crate) fn modules_in_effect(
    entries: &[(u16, String)],
    disabled: &BTreeSet<String>,
) -> ModulesInEffect {
    let mut in_effect: BTreeMap<String, u16> = BTreeMap::new();
    for (priority, name) in entries {
        if disabled.contains(name) {
            continue;
        }
        let top = in_effect.entry(name.clone()).or_insert(*priority);
        *top = (*top).max(*priority);
    }
    let mut shadowed: Vec<(String, u16, u16)> = entries
        .iter()
        .filter(|(priority, _)| is_local_priority(*priority))
        .filter_map(|(priority, name)| {
            let top = *in_effect.get(name)?;
            (*priority < top).then(|| (name.clone(), *priority, top))
        })
        .collect();
    shadowed.sort();
    shadowed.dedup();
    ModulesInEffect {
        in_effect,
        shadowed,
    }
}

/// The modules in the active policy store whose copy in effect is the
/// administrator's, with their CIL, and the modules turned off with
/// `semodule -d`.
///
/// Every priority directory is listed, so each name's copy in effect can
/// be chosen first ([`modules_in_effect`]). A module is recorded when that
/// copy is at a local priority ([`is_local_priority`]) and not
/// generated by selinux-policy. A local copy below the one in effect does
/// nothing on the host, so it is not recorded, and is a warning naming
/// the module and both priorities. A module named in `modules/disabled/`
/// goes to `disabled_modules` with its origin.
///
/// A recorded module's `cil` is read through the gate's byte read, capped
/// at [`MAX_MODULE_CIL_BYTES`], and decompressed when it starts with the
/// bzip2 magic; the decompressed text has the same cap. A module whose
/// name libsemanage does not accept, whose file cannot be read, is over
/// the cap, does not decompress or is not text is not recorded, and is a
/// warning naming the module, escaped.
///
/// Every directory is read in full or reported: a listing cut short by an
/// entry error would look like a complete one with modules missing. When
/// a priority directory or `disabled/` is not read in full, which copy of
/// a module is in effect, and whether it is turned off, is not known, so
/// no custom module is recorded and a warning says they were withheld;
/// the names in a `disabled/` that was read are still recorded. The same
/// holds when the store's [`COMMIT_NUM`] is missing, unreadable, or
/// differs after the last read from what it was before the first: a
/// commit replaced the store part way through, and reads that all
/// succeeded may mix two generations. No lock is taken. An entry of
/// `modules/` that libsemanage would not read as a priority
/// ([`modules_entry`]) is never read as one, and leaves the inventory not
/// read in full: what libsemanage makes of a store holding one depends on
/// the name, and inspectah reads only `001` to `999`, a conservative rule
/// ([`ModulesEntry::NotAPriority`]). A missing store
/// is no finding on a host without SELinux; on a host with an SELinux
/// config it is reported, since the modules could not be read. A store
/// whose listing names no `disabled/` has nothing disabled; one it names
/// and a read then does not find was removed by a commit, and is not
/// read in full. Whenever the modules
/// were not read, `module_inventory` says so, so that a fleet merge does
/// not read the host as one with no custom module.
///
/// A warning names a directory by its place in the store and an error by
/// its kind only: an I/O error's text can carry the path (see
/// [`PolicyStore`]).
fn collect_custom_modules(
    exec: &dyn Executor,
    section: &mut SelinuxSection,
    warnings: &mut Vec<Warning>,
    store: &PolicyStore,
) {
    let label = PolicyStore::LABEL;
    let commit_num = store.join(COMMIT_NUM);
    let generation = exec.read_file_bytes(&commit_num, MAX_COMMIT_NUM_BYTES);
    let modules_dir = store.join("modules");
    let dirs = match exec.read_dir_strict(&modules_dir) {
        Ok(dirs) => dirs,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound
                || exec.file_exists(Path::new(SELINUX_CONFIG_PATH))
            {
                warnings.push(selinux_warning(format!(
                    "SELinux custom policy modules not read: modules/ in {label}: {}",
                    e.kind()
                )));
                section.module_inventory = ModuleInventory::Incomplete;
            }
            return;
        }
    };

    let mut entries: Vec<(u16, String)> = Vec::new();
    let mut every_priority_read = true;
    for dir in &dirs {
        let priority = match modules_entry(dir) {
            ModulesEntry::Priority(priority) => priority,
            ModulesEntry::Disabled | ModulesEntry::Hidden => continue,
            ModulesEntry::NotAPriority => {
                every_priority_read = false;
                warnings.push(selinux_warning(format!(
                    "SELinux custom policy modules not read: modules/ in {label} holds \"{}\", \
                     which is not a priority libsemanage reads (001 to 999)",
                    dir.escape_debug()
                )));
                continue;
            }
        };
        match exec.read_dir_strict(&modules_dir.join(dir)) {
            Ok(names) => entries.extend(names.into_iter().map(|name| (priority, name))),
            Err(e) => {
                every_priority_read = false;
                warnings.push(selinux_warning(format!(
                    "SELinux custom policy modules not read: the priority {priority} modules \
                     in {label}: {}",
                    e.kind()
                )));
            }
        }
    }

    // A `disabled/` the listing did not name is none; one it named and a
    // read does not find was taken away since, by a store commit.
    let disabled: Option<BTreeSet<String>> = if !dirs.iter().any(|d| d == DISABLED_DIR) {
        Some(BTreeSet::new())
    } else {
        match exec.read_dir_strict(&modules_dir.join(DISABLED_DIR)) {
            Ok(names) => Some(names.into_iter().collect()),
            Err(e) => {
                warnings.push(selinux_warning(format!(
                    "SELinux disabled policy modules not read: modules/{DISABLED_DIR}/ in \
                     {label}: {}",
                    e.kind()
                )));
                None
            }
        }
    };

    let generation = match generation {
        Ok(generation) => Some(generation),
        Err(e) => {
            warnings.push(commit_num_warning(&e));
            None
        }
    };

    let local_copy = |name: &str| {
        entries.iter().any(|(priority, entry)| {
            entry == name && is_local_priority(*priority) && !is_policy_generated(*priority, entry)
        })
    };
    if let Some(disabled) = &disabled {
        section.disabled_modules = disabled
            .iter()
            .map(|name| DisabledModule {
                name: name.clone(),
                origin: if local_copy(name) {
                    ModuleOrigin::Local
                } else {
                    ModuleOrigin::Packaged
                },
            })
            .collect();
    }

    // Without every priority directory, a lower copy can read as the one
    // in effect; without `disabled/`, a module turned off can read as on;
    // without the generation, the reads may span a commit. Either way no
    // module's status is known, so none is recorded.
    let (Some(disabled), Some(generation)) = (disabled.filter(|_| every_priority_read), generation)
    else {
        withhold_custom_modules(section, warnings);
        return;
    };

    let effect = modules_in_effect(&entries, &disabled);
    for (name, priority, top) in &effect.shadowed {
        if !is_policy_generated(*priority, name) {
            warnings.push(selinux_warning(format!(
                "SELinux policy module \"{}\" at priority {priority} not carried: the copy at \
                 priority {top} is the one in effect",
                name.escape_debug()
            )));
        }
    }

    let custom_modules: Vec<LocalModule> = effect
        .in_effect
        .into_iter()
        .filter(|(name, priority)| {
            is_local_priority(*priority) && !is_policy_generated(*priority, name)
        })
        .filter_map(|(name, priority)| {
            let refusal = |why: String| {
                selinux_warning(format!(
                    "SELinux policy module \"{}\" not carried: {why}",
                    name.escape_debug()
                ))
            };
            let Ok(module_name) = ModuleName::try_from(name.clone()) else {
                warnings.push(refusal("libsemanage does not accept its name".into()));
                return None;
            };
            let cil = store.join(&format!("modules/{}/{name}/cil", priority_dir(priority)));
            match read_module_cil(exec, &cil) {
                Ok(cil) => Some(LocalModule {
                    name: module_name,
                    cil,
                    redacted: false,
                    aggregate: None,
                }),
                Err(fault) => {
                    warnings.push(refusal(fault.describe(label)));
                    None
                }
            }
        })
        .collect();

    // Every read since the first of `commit_num` saw one generation only
    // if it is unchanged now.
    match exec.read_file_bytes(&commit_num, MAX_COMMIT_NUM_BYTES) {
        Ok(after) if after == generation => section.custom_modules = custom_modules,
        Ok(_) => {
            warnings.push(selinux_warning(format!(
                "SELinux custom policy modules not read: {label} was committed to while they \
                 were read"
            )));
            withhold_custom_modules(section, warnings);
        }
        Err(e) => {
            warnings.push(commit_num_warning(&e));
            withhold_custom_modules(section, warnings);
        }
    }
}

/// Record that the store's custom modules are not known: none is
/// recorded, the inventory is incomplete, and a warning says why.
fn withhold_custom_modules(section: &mut SelinuxSection, warnings: &mut Vec<Warning>) {
    section.custom_modules.clear();
    section.module_inventory = ModuleInventory::Incomplete;
    warnings.push(selinux_warning(format!(
        "SELinux custom policy modules withheld: the module inventory of {} was not read in \
         full, so which modules are in effect is not known",
        PolicyStore::LABEL
    )));
}

/// The warning for a store's `commit_num` that could not be read, naming
/// the error by its kind only.
fn commit_num_warning(e: &std::io::Error) -> Warning {
    selinux_warning(format!(
        "SELinux custom policy modules not read: {COMMIT_NUM} in {}: {}",
        PolicyStore::LABEL,
        e.kind()
    ))
}

/// The magic number every bzip2 stream starts with. libsemanage
/// compresses each module's `cil` with bzip2 unless `semanage.conf` sets
/// `bzip-blocksize=0`, which stores it plain.
const BZIP2_MAGIC: &[u8] = b"BZh";

/// Why a module's CIL was not read.
#[derive(Debug)]
pub(crate) enum CilFault {
    /// The file is over [`MAX_MODULE_CIL_BYTES`], compressed or not.
    TooLarge,
    /// The file could not be read: the error's kind, never its text.
    Read(std::io::ErrorKind),
    /// It starts with the bzip2 magic and does not decompress.
    Decompress,
    /// The decompressed text is not UTF-8.
    NotText,
}

impl CilFault {
    /// The reason, naming the store by `label`, never by its path.
    pub(crate) fn describe(&self, label: &str) -> String {
        match self {
            Self::TooLarge => {
                format!("its CIL is over the {MAX_MODULE_CIL_BYTES} byte read limit")
            }
            Self::Read(kind) => format!("its CIL in {label} was not read: {kind}"),
            Self::Decompress => format!("its CIL in {label} did not decompress"),
            Self::NotText => format!("its CIL in {label} is not text"),
        }
    }
}

/// A module's CIL text from its `cil` file at `path`: plain, or bzip2
/// decompressed by a pure-Rust decoder, so neither the host nor the
/// machine running the scan needs `bzcat`.
fn read_module_cil(exec: &dyn Executor, path: &Path) -> Result<String, CilFault> {
    let as_fault = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::FileTooLarge => CilFault::TooLarge,
        kind => CilFault::Read(kind),
    };
    let stored = exec
        .read_file_bytes(path, MAX_MODULE_CIL_BYTES)
        .map_err(as_fault)?;
    decode_module_cil(stored)
}

/// A module's CIL text from the bytes of its store `cil` file: plain, or
/// bzip2 decompressed, with the decompressed text capped at
/// [`MAX_MODULE_CIL_BYTES`] too. For the host's store and the base
/// image's alike.
pub(crate) fn decode_module_cil(stored: Vec<u8>) -> Result<String, CilFault> {
    if stored.len() > MAX_MODULE_CIL_BYTES {
        return Err(CilFault::TooLarge);
    }
    let text = if stored.starts_with(BZIP2_MAGIC) {
        read_capped(
            bzip2::read::BzDecoder::new(stored.as_slice()),
            MAX_MODULE_CIL_BYTES,
        )
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::FileTooLarge => CilFault::TooLarge,
            _ => CilFault::Decompress,
        })?
    } else {
        stored
    };
    String::from_utf8(text).map_err(|_| CilFault::NotText)
}

/// A warning from this inspector.
fn selinux_warning(message: String) -> Warning {
    Warning {
        inspector: "selinux".into(),
        message,
        severity: None,
        extra: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Boolean overrides
// ---------------------------------------------------------------------------

/// The active store's record of the booleans set persistently: a comment
/// header, then one `name=0|1` line per boolean (libsemanage's format,
/// checked in a `rhel-bootc:10.3` container).
pub(crate) const BOOLEANS_LOCAL: &str = "booleans.local";

/// Why a `booleans.local` line was not read. A warning names the line by
/// its number and this reason, never by its text: warnings are not
/// redacted, and a line that is not what libsemanage writes can hold
/// anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BooleanLineFault {
    /// No `=`.
    NoAssignment,
    /// The name before `=` is not an SELinux boolean name.
    Name,
    /// The value after `=` is not one libsemanage reads.
    Value,
}

impl BooleanLineFault {
    fn describe(self) -> &'static str {
        match self {
            Self::NoAssignment => "no name=value assignment",
            Self::Name => "the name is not an SELinux boolean name",
            Self::Value => "the value is not 0, 1, true or false",
        }
    }
}

/// Parses one `booleans.local` assignment.
fn parse_boolean_line(line: &str) -> Result<SelinuxBoolean, BooleanLineFault> {
    let (name, value) = line.split_once('=').ok_or(BooleanLineFault::NoAssignment)?;
    let name = name.trim();
    if !is_boolean_name(name) {
        return Err(BooleanLineFault::Name);
    }
    let value = match value.trim() {
        "1" | "true" | "TRUE" => true,
        "0" | "false" | "FALSE" => false,
        _ => return Err(BooleanLineFault::Value),
    };
    Ok(SelinuxBoolean {
        name: name.to_string(),
        value,
    })
}

/// Parses `booleans.local` into the booleans it sets and, by 1-based line
/// number, the lines it could not read. libsemanage writes `name=0|1` and
/// also reads `true`/`false`; comment and blank lines are skipped.
pub(crate) fn parse_booleans_local(
    text: &str,
) -> (Vec<SelinuxBoolean>, Vec<(usize, BooleanLineFault)>) {
    let mut booleans = Vec::new();
    let mut faults = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match parse_boolean_line(trimmed) {
            Ok(boolean) => booleans.push(boolean),
            Err(fault) => faults.push((index + 1, fault)),
        }
    }
    (booleans, faults)
}

/// Parses `semanage boolean -l -C`, which lists only the booleans set
/// locally. Each row prints the running value, then the persistent one;
/// the persistent one is what the host keeps across a reboot.
fn parse_semanage_local_booleans(text: &str) -> Vec<SelinuxBoolean> {
    text.lines()
        .filter_map(|line| BOOL_RE.captures(line.trim()))
        .map(|caps| SelinuxBoolean {
            name: caps[1].to_string(),
            value: &caps[3] == "on",
        })
        .collect()
}

/// Collects the booleans set persistently on the host.
///
/// The source is the active store's `booleans.local`, which `setsebool
/// -P` and `semanage boolean -m` write; it is a file read, so it does not
/// need `semanage` on the host. When the store cannot be read, `semanage
/// boolean -l -C` lists the same set. A runtime-only change is in neither
/// and is not collected: the host loses it at its next boot.
///
/// `semanage boolean -l` without `-C` is not used: a persistent change
/// rewrites the policy default it prints, so a "current differs from
/// default" filter over it keeps exactly the runtime-only changes and
/// drops the persistent ones.
fn collect_boolean_overrides(
    exec: &dyn Executor,
    section: &mut SelinuxSection,
    warnings: &mut Vec<Warning>,
    degraded_reasons: &mut Vec<String>,
    store: &PolicyStore,
) {
    let label = PolicyStore::LABEL;
    match exec.read_file(&store.join(BOOLEANS_LOCAL)) {
        Ok(content) => {
            let (booleans, faults) = parse_booleans_local(&content);
            section.boolean_overrides = booleans;
            if !faults.is_empty() {
                let lines: Vec<String> = faults
                    .iter()
                    .map(|(line, fault)| format!("line {line} ({})", fault.describe()))
                    .collect();
                warnings.push(selinux_warning(format!(
                    "SELinux {BOOLEANS_LOCAL} lines not read in {label}: {}",
                    lines.join(", ")
                )));
            }
            return;
        }
        // A readable store with no `booleans.local`: nothing set locally.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && exec.file_exists(store.root()) => {
            return;
        }
        Err(_) => {}
    }

    let host_root = exec.host_root().to_string_lossy().to_string();
    let res = exec.run("chroot", &[&host_root, "semanage", "boolean", "-l", "-C"]);
    if res.success() {
        section.boolean_overrides = parse_semanage_local_booleans(&res.stdout);
        return;
    }

    // No store and no semanage on a host without SELinux: nothing to read.
    if !exec.file_exists(Path::new(SELINUX_CONFIG_PATH)) {
        return;
    }
    warnings.push(selinux_warning(format!(
        "SELinux booleans set with setsebool -P not read: {BOOLEANS_LOCAL} in {label} is not \
         readable and semanage boolean -l -C failed"
    )));
    degraded_reasons.push("persistent SELinux booleans unavailable".into());
}

// ---------------------------------------------------------------------------
// Custom fcontext rules
// ---------------------------------------------------------------------------

/// Reads custom local fcontext rules, preferring the policy store files and
/// falling back to `semanage fcontext -l -C` via chroot.
///
/// Order is the property this collector has to preserve, not just the data:
/// `file_contexts.local` and `file_contexts.subs` hold rules in insertion
/// order, which is also the order the policy resolves overlapping local
/// expressions by (recency). `semanage fcontext -l -C` prints the same
/// local table sorted by expression instead, which can silently invert
/// which rule wins — so it is read only when neither store file is.
/// `file_contexts.subs_dist` is the distro's own substitutions and is never
/// collected.
fn collect_fcontext_rules(exec: &dyn Executor, section: &mut SelinuxSection, policy_type: &str) {
    let local_path = format!("/etc/selinux/{policy_type}/contexts/files/file_contexts.local");
    let subs_path = format!("/etc/selinux/{policy_type}/contexts/files/file_contexts.subs");

    let local = exec.read_file(Path::new(&local_path)).ok();
    let subs = exec.read_file(Path::new(&subs_path)).ok();

    if local.is_none() && subs.is_none() {
        let host_root = exec.host_root().to_string_lossy().to_string();
        let res = exec.run("chroot", &[&host_root, "semanage", "fcontext", "-l", "-C"]);
        if res.success() {
            section.fcontext_rules = parse_semanage_fcontext_list(&res.stdout);
        }
        section.fcontext_source = FcontextSource::SemanageList;
        return;
    }

    let mut rules = Vec::new();
    if let Some(content) = local {
        rules.extend(content.lines().filter_map(parse_file_contexts_local_line));
    }
    if let Some(content) = subs {
        rules.extend(content.lines().filter_map(parse_file_contexts_subs_line));
    }
    section.fcontext_rules = rules;
    section.fcontext_source = FcontextSource::PolicyStore;
}

/// Parses `user:role:type[:level]`. `level`, when present, may itself
/// contain `:` (an MLS range like `s0-s0:c0`), so it captures everything
/// after the third colon.
fn parse_selinux_context(text: &str) -> Option<SelinuxContext> {
    let mut parts = text.splitn(4, ':');
    let user = parts.next()?.to_string();
    let role = parts.next()?.to_string();
    let type_ = parts.next()?.to_string();
    if user.is_empty() || role.is_empty() || type_.is_empty() {
        return None;
    }
    let level = parts.next().map(|s| s.to_string());
    Some(SelinuxContext {
        user,
        role,
        type_,
        level,
    })
}

/// Maps a `file_contexts.local` flag token to its file type. These are the
/// literal tokens the policy store file uses, distinct from both the CLI
/// `-f` letter ([`FcontextFileType::semanage_flag`]) and the `-l -C` type
/// column text ([`FcontextFileType::parse_column`]).
fn parse_local_flag_token(token: &str) -> Option<FcontextFileType> {
    match token {
        "--" => Some(FcontextFileType::RegularFile),
        "-d" => Some(FcontextFileType::Directory),
        "-c" => Some(FcontextFileType::CharDevice),
        "-b" => Some(FcontextFileType::BlockDevice),
        "-s" => Some(FcontextFileType::Socket),
        "-l" => Some(FcontextFileType::Symlink),
        "-p" => Some(FcontextFileType::NamedPipe),
        _ => None,
    }
}

/// Parses one `file_contexts.local` line: `regex [flag] user:role:type[:level]`,
/// whitespace-separated. `<<none>>` as the context means `Unlabel`; an
/// absent flag token means [`FcontextFileType::All`]. A `#`-prefixed line is
/// a comment and is skipped (`None`); any other line this shape cannot
/// place becomes `Unparsed` rather than being dropped, so the preferred
/// source doesn't lose data the fallback `-l -C` source would have kept.
pub fn parse_file_contexts_local_line(line: &str) -> Option<FcontextRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('#') {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let (spec, file_type, context_token) = match tokens.as_slice() {
        [spec, context] => (*spec, FcontextFileType::All, *context),
        [spec, flag, context] => match parse_local_flag_token(flag) {
            Some(file_type) => (*spec, file_type, *context),
            None => {
                return Some(FcontextRule::Unparsed {
                    raw: trimmed.to_string(),
                    hosts: None,
                });
            }
        },
        _ => {
            return Some(FcontextRule::Unparsed {
                raw: trimmed.to_string(),
                hosts: None,
            });
        }
    };

    if context_token.eq_ignore_ascii_case("<<none>>") {
        return Some(FcontextRule::Unlabel {
            spec: spec.to_string(),
            file_type,
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        });
    }

    match parse_selinux_context(context_token) {
        Some(context) => Some(FcontextRule::Label {
            spec: spec.to_string(),
            file_type,
            context,
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        None => Some(FcontextRule::Unparsed {
            raw: trimmed.to_string(),
            hosts: None,
        }),
    }
}

/// Parses one `file_contexts.subs` line: `subject labeled_like`,
/// whitespace-separated, exactly two tokens. A `#`-prefixed line is a
/// comment and is skipped (`None`); any other line this shape cannot place
/// becomes `Unparsed` rather than being dropped (see
/// `parse_file_contexts_local_line`).
pub fn parse_file_contexts_subs_line(line: &str) -> Option<FcontextRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('#') {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let [subject, labeled_like] = tokens.as_slice() else {
        return Some(FcontextRule::Unparsed {
            raw: trimmed.to_string(),
            hosts: None,
        });
    };
    let (subject, labeled_like) = (subject.to_string(), labeled_like.to_string());
    Some(FcontextRule::Equivalence {
        subject,
        labeled_like,
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    })
}

/// Parses the full `semanage fcontext -l -C` output, skipping header lines
/// (both the table header and the `SELinux Local fcontext Equivalence`
/// section header start with `SELinux`). Every other non-blank line is
/// handed to [`parse_semanage_line`], whose own shape-based matching
/// decides table row, equivalence row, or `Unparsed` regardless of which
/// section it came from.
fn parse_semanage_fcontext_list(text: &str) -> Vec<FcontextRule> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("SELinux"))
        .filter_map(parse_semanage_line)
        .collect()
}

/// Parses one non-header, non-blank line of `semanage fcontext -l -C`
/// output. A row split by a run of two or more spaces into exactly three
/// columns with a recognized type column is `Label` (or `Unlabel` when the
/// context is `<<None>>`, case-insensitively); an `x = y` row is
/// `Equivalence`; anything else becomes `Unparsed` so the renderer can
/// print it for the operator to transcribe.
pub fn parse_semanage_line(line: &str) -> Option<FcontextRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let columns: Vec<&str> = FCONTEXT_TABLE_SPLIT_RE.split(trimmed).collect();
    if let [spec, type_col, context_col] = columns.as_slice()
        && let Some(file_type) = FcontextFileType::parse_column(type_col)
    {
        if context_col.eq_ignore_ascii_case("<<none>>") {
            return Some(FcontextRule::Unlabel {
                spec: spec.to_string(),
                file_type,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            });
        }
        if let Some(context) = parse_selinux_context(context_col) {
            return Some(FcontextRule::Label {
                spec: spec.to_string(),
                file_type,
                context,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            });
        }
    }

    if let Some(caps) = FCONTEXT_EQUIV_RE.captures(trimmed) {
        return Some(FcontextRule::Equivalence {
            subject: caps[1].to_string(),
            labeled_like: caps[2].to_string(),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        });
    }

    Some(FcontextRule::Unparsed {
        raw: trimmed.to_string(),
        hosts: None,
    })
}

// ---------------------------------------------------------------------------
// Custom port labels
// ---------------------------------------------------------------------------

/// The active store's record of the port labels set with `semanage port
/// -a`: one `portcon <protocol> <port or low - high> <context>` line each
/// (libsemanage's `ports_file.c`), under a comment header.
pub(crate) const PORTS_LOCAL: &str = "ports.local";

/// Parses `ports.local` into the port labels it sets and the 1-based
/// numbers of the lines it could not read. Comment and blank lines are
/// skipped. The label is the context's type, its third field. Shared with
/// the base image's store.
pub(crate) fn parse_ports_local(text: &str) -> (Vec<SelinuxPortLabel>, Vec<usize>) {
    let mut labels = Vec::new();
    let mut faults = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match parse_portcon(trimmed) {
            Some(label) => labels.push(label),
            None => faults.push(index + 1),
        }
    }
    (labels, faults)
}

/// One `portcon` line, or `None` when it is not one libsemanage writes.
///
/// libsemanage writes a range as `low - high`, a space each side of the
/// dash (`port_print` in `ports_file.c`); `low-high` is read too. Either
/// is kept as `low-high`.
fn parse_portcon(line: &str) -> Option<SelinuxPortLabel> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let (protocol, port, context) = match fields.as_slice() {
        ["portcon", protocol, port, context] => (*protocol, (*port).to_string(), *context),
        ["portcon", protocol, low, "-", high, context] => {
            (*protocol, format!("{low}-{high}"), *context)
        }
        _ => return None,
    };
    let is_port = |p: &str| p.parse::<u16>().is_ok();
    let port_ok = match port.split_once('-') {
        Some((low, high)) => is_port(low) && is_port(high),
        None => is_port(&port),
    };
    let label_type = context.split(':').nth(2).filter(|t| !t.is_empty())?;
    (port_ok && protocol.chars().all(|c| c.is_ascii_lowercase()) && !protocol.is_empty()).then(
        || SelinuxPortLabel {
            protocol: protocol.to_string(),
            port,
            label_type: label_type.to_string(),
            disposition: Disposition::included(),
            aggregate: None,
        },
    )
}

/// Reads the port labels from the store's `ports.local`, not from
/// `semanage port -l -C`, which reports nothing, silently, on a host
/// without `semanage`. An absent file means none were set; one that
/// cannot be read, and each line that does not parse, is a warning that
/// names the store by its label and a line by its number.
fn collect_port_labels(
    exec: &dyn Executor,
    section: &mut SelinuxSection,
    warnings: &mut Vec<Warning>,
    store: &PolicyStore,
) {
    let label = PolicyStore::LABEL;
    let text = match exec.read_file(&store.join(PORTS_LOCAL)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            warnings.push(selinux_warning(format!(
                "SELinux port labels not read: {PORTS_LOCAL} in {label}: {}",
                e.kind()
            )));
            return;
        }
    };
    let (labels, faults) = parse_ports_local(&text);
    section.port_labels = labels;
    if !faults.is_empty() {
        let lines: Vec<String> = faults.iter().map(|n| format!("line {n}")).collect();
        warnings.push(selinux_warning(format!(
            "SELinux {PORTS_LOCAL} lines not read in {label}: {}",
            lines.join(", ")
        )));
    }
}

// ---------------------------------------------------------------------------
// FIPS mode
// ---------------------------------------------------------------------------

/// The kernel's FIPS switch.
const FIPS_ENABLED_PATH: &str = "/proc/sys/crypto/fips_enabled";

/// Reads [`FIPS_ENABLED_PATH`]. A missing file is FIPS off: a kernel
/// built without FIPS support has none. Any other read error records the
/// mode as not read (`None`), with a warning.
fn collect_fips_mode(
    exec: &dyn Executor,
    section: &mut SelinuxSection,
    warnings: &mut Vec<Warning>,
) {
    section.fips_mode = match exec.read_file(Path::new(FIPS_ENABLED_PATH)) {
        Ok(content) => Some(content.trim() == "1"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(e) => {
            warnings.push(selinux_warning(format!(
                "FIPS mode not read: {FIPS_ENABLED_PATH}: {}",
                e.kind()
            )));
            None
        }
    };
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::selinux_config::ConfigWarning;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::inspector::RpmState;
    use inspectah_core::traits::progress::NullProgress;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::system::SourceSystem;

    fn test_source_system() -> SourceSystem {
        SourceSystem::PackageBased {
            os_release: OsRelease {
                name: "Red Hat Enterprise Linux".into(),
                version_id: "9.4".into(),
                id: "rhel".into(),
                ..Default::default()
            },
        }
    }

    fn empty_rpm_state() -> RpmState {
        RpmState::default()
    }

    /// The policy store under `/etc/selinux/<type>/` is claimed by rule;
    /// the configuration beside it is not.
    #[test]
    fn policy_store_paths() {
        for (path, claimed) in [
            ("/etc/selinux/targeted/active/commit_num", true),
            ("/etc/selinux/targeted/active/policy.kern", true),
            ("/etc/selinux/targeted/active/modules/400/app/cil", true),
            ("/etc/selinux/targeted/policy/policy.33", true),
            ("/etc/selinux/mls/policy/policy.34", true),
            ("/etc/selinux/targeted/tmp/modules/400/app/cil", true),
            ("/etc/selinux/targeted/semanage.read.LOCK", true),
            ("/etc/selinux/targeted/semanage.trans.LOCK", true),
            ("/etc/selinux/config", false),
            ("/etc/selinux/semanage.conf", false),
            ("/etc/selinux/targeted/active", false),
            ("/etc/selinux/targeted/setrans.conf", false),
            (
                "/etc/selinux/targeted/contexts/files/file_contexts.local",
                false,
            ),
            ("/etc/selinux/targeted/active.bak/commit_num", false),
            ("/etc/selinux/semanage.read.LOCK", false),
            ("/etc/selinux//active/commit_num", false),
            ("/var/lib/selinux/targeted/active/commit_num", false),
        ] {
            assert_eq!(is_policy_store_path(path), claimed, "{path}");
        }
    }

    // ---- Test 1: test_selinux_mode_enforcing ----

    #[test]
    fn test_selinux_mode_enforcing() {
        let exec = MockExecutor::new().with_command(
            "getenforce",
            ExecResult {
                stdout: "Enforcing\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        // May be Ok or Degraded (due to semanage unavailable)
        let section = extract_section(&result);
        assert_eq!(host_mode(section).running, Some(SelinuxMode::Enforcing));
    }

    // ---- Test 2: test_selinux_mode_permissive ----

    #[test]
    fn test_selinux_mode_permissive() {
        let exec = MockExecutor::new().with_command(
            "getenforce",
            ExecResult {
                stdout: "Permissive\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(host_mode(section).running, Some(SelinuxMode::Permissive));
    }

    // ---- Test 3: test_selinux_mode_disabled ----

    #[test]
    fn test_selinux_mode_disabled() {
        let exec = MockExecutor::new().with_command(
            "getenforce",
            ExecResult {
                stdout: "Disabled\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(host_mode(section).running, Some(SelinuxMode::Disabled));
    }

    // ---- Test 4: test_selinux_mode_fallback_sysfs ----

    #[test]
    fn test_selinux_mode_fallback_sysfs() {
        // getenforce fails (not found), sysfs reports "1" -> Enforcing
        let exec = MockExecutor::new().with_file("/sys/fs/selinux/enforce", "1\n");

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(host_mode(section).running, Some(SelinuxMode::Enforcing));
    }

    // ---- Test 5: test_policy_type_targeted ----

    #[test]
    fn test_policy_type_targeted() {
        let config_content = "# This file controls the state of SELinux on the system.\n\
            SELINUX=enforcing\n\
            SELINUXTYPE=targeted\n";

        let exec = MockExecutor::new()
            .with_file("/etc/selinux/config", config_content)
            .with_command(
                "getenforce",
                ExecResult {
                    stdout: "Enforcing\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let (section, warnings) = inspect_with(&exec);
        assert_eq!(host_mode(&section).policy_type.as_deref(), Some("targeted"));
        assert_eq!(host_mode(&section).configured, Some(SelinuxMode::Enforcing));
        for refused in [
            ConfigWarning::NoModeLine,
            ConfigWarning::PolicyTypeNotCilName,
        ] {
            let refused = refused.to_string();
            assert!(
                !warnings.iter().any(|w| w.message == refused),
                "{warnings:?}"
            );
        }
    }

    // ---- Test 6: custom modules come from the active policy store ----

    /// The inspector's output over `exec`, with the warnings.
    fn inspect_with(exec: &MockExecutor) -> (SelinuxSection, Vec<Warning>) {
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = match SelinuxInspector::new().inspect(&ctx, &NullProgress) {
            Ok(output) => output,
            Err(InspectorError::Degraded { partial, .. }) => *partial,
            Err(e) => panic!("unexpected error: {e}"),
        };
        match output.section {
            SectionData::Selinux(section) => (section, output.warnings),
            other => panic!("expected Selinux section, got {other:?}"),
        }
    }

    /// The names of the recorded modules.
    fn module_names(section: &SelinuxSection) -> Vec<&str> {
        section
            .custom_modules
            .iter()
            .map(|m| m.name.as_str())
            .collect()
    }

    /// A host with an SELinux config of `SELINUXTYPE=<policy_type>`, an
    /// optional `semanage.conf`, and the module store `modules` laid out
    /// as `(store_root, priority, module names)`. Each module at a numeric
    /// priority has a plain `cil` file.
    fn module_host(
        policy_type: &str,
        semanage_conf: Option<&str>,
        modules: &[(&str, &str, &[&str])],
    ) -> MockExecutor {
        let mut exec = MockExecutor::new().with_file(
            "/etc/selinux/config",
            &format!("SELINUX=enforcing\nSELINUXTYPE={policy_type}\n"),
        );
        if let Some(conf) = semanage_conf {
            exec = exec.with_file("/etc/selinux/semanage.conf", conf);
        }
        let mut priorities: std::collections::BTreeMap<String, Vec<&str>> = Default::default();
        for (root, priority, names) in modules {
            let modules_dir = format!("{root}/{policy_type}/active/modules");
            priorities
                .entry(modules_dir.clone())
                .or_default()
                .push(priority);
            exec = exec.with_dir(&format!("{modules_dir}/{priority}"), names.to_vec());
            if priority.parse::<u16>().is_ok() {
                for name in *names {
                    exec = exec.with_file(
                        &format!("{modules_dir}/{priority}/{name}/cil"),
                        &format!("(type {name}_t)\n"),
                    );
                }
            }
        }
        for (dir, entries) in priorities {
            let commit_num = dir.replace("/modules", "/commit_num");
            exec = exec.with_dir(&dir, entries).with_file(&commit_num, "7");
        }
        exec
    }

    #[test]
    fn custom_modules_are_read_from_the_policy_store() {
        let var = "/var/lib/selinux";
        let etc = "/etc/selinux";
        // (case, policy type, semanage.conf, store layout, expected modules)
        type Case<'a> = (
            &'a str,
            &'a str,
            Option<&'a str>,
            Vec<(&'a str, &'a str, &'a [&'a str])>,
            &'a [&'a str],
        );
        let cases: Vec<Case> = vec![
            (
                "priority 400 in the default store, sorted",
                "targeted",
                None,
                vec![(var, "400", &["webapp", "myapp", "permissive_rhcd_t"])],
                &["myapp", "permissive_rhcd_t", "webapp"],
            ),
            (
                "the base policy (100) and packaged modules (200) are not local",
                "targeted",
                None,
                vec![
                    (var, "100", &["apache", "base"]),
                    (var, "200", &["container"]),
                    (var, "400", &["myapp"]),
                    (var, "disabled", &["zebra"]),
                ],
                &["myapp"],
            ),
            (
                "any other numeric priority is local; a name at two is listed once",
                "targeted",
                None,
                vec![
                    (var, "300", &["myapp", "lowprio"]),
                    (var, "400", &["myapp"]),
                    (var, "500", &["override"]),
                ],
                &["lowprio", "myapp", "override"],
            ),
            (
                "a priority below 100 is a three-digit directory, its spelling kept",
                "targeted",
                None,
                vec![
                    (var, "001", &["one"]),
                    (var, "050", &["fifty", "twice"]),
                    (var, "099", &["twice"]),
                ],
                &["fifty", "one", "twice"],
            ),
            (
                "modules selinux-policy generates at 400 are not local",
                "targeted",
                None,
                vec![(var, "400", &["extra_varrun", "extra_binsbin", "myapp"])],
                &["myapp"],
            ),
            (
                "a generated module's name at another priority is the administrator's",
                "targeted",
                None,
                vec![
                    (var, "400", &["extra_varrun"]),
                    (var, "500", &["extra_varrun"]),
                    (var, "300", &["extra_binsbin"]),
                ],
                &["extra_binsbin", "extra_varrun"],
            ),
            (
                "the policy type comes from the SELinux config",
                "mls",
                None,
                vec![(var, "400", &["mlsapp"])],
                &["mlsapp"],
            ),
            (
                "semanage.conf relocates the store",
                "targeted",
                Some("module-store = direct\nstore-root=/etc/selinux\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &["myapp"],
            ),
            (
                "a quoted store-root is the path inside the quotes",
                "targeted",
                Some("store-root = \"/etc/selinux\"\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &["myapp"],
            ),
            (
                "the last store-root assignment wins",
                "targeted",
                Some("store-root=/var/lib/selinux\nstore-root =\t/etc/selinux\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &["myapp"],
            ),
            (
                "a commented-out store-root is no assignment",
                "targeted",
                Some("store-root=/etc/selinux\n# store-root=/var/lib/selinux\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &["myapp"],
            ),
            (
                "an unquoted value runs to the end of the line, # included",
                "targeted",
                Some("store-root=/etc/selinux # bootc\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &[],
            ),
            (
                "an empty value sets nothing",
                "targeted",
                Some("store-root=/etc/selinux\nstore-root = \"\"\n"),
                vec![(etc, "400", &["myapp"]), (var, "400", &["stale"])],
                &["myapp"],
            ),
            (
                "the /etc/selinux policy directory is not the default store",
                "targeted",
                None,
                vec![(etc, "400", &["not_a_store"])],
                &[],
            ),
        ];
        for (case, policy_type, conf, layout, expected) in cases {
            let (section, warnings) = inspect_with(&module_host(policy_type, conf, &layout));
            assert_eq!(module_names(&section), expected, "{case}");
            assert!(
                !warnings.iter().any(|w| w.message.contains("its CIL")),
                "{case}: {warnings:?}"
            );
        }
    }

    // ---- Test 7: a missing store ----

    #[test]
    fn missing_module_store_warns_only_when_selinux_is_configured() {
        // SELinux configured, no store: the modules could not be read.
        let (section, warnings) = inspect_with(&module_host("targeted", None, &[]));
        assert!(section.custom_modules.is_empty());
        assert!(
            warnings.iter().any(|w| w.message
                == format!(
                    "SELinux custom policy modules not read: modules/ in {}: entity not found",
                    PolicyStore::LABEL
                )),
            "{warnings:?}"
        );

        // No SELinux at all: nothing to report.
        let (section, warnings) = inspect_with(&MockExecutor::new());
        assert!(section.custom_modules.is_empty());
        assert!(
            !warnings
                .iter()
                .any(|w| w.message.contains("modules not read")),
            "{warnings:?}"
        );
    }

    // ---- Test 7b: modules turned off with semodule -d ----

    #[test]
    fn disabled_modules_are_kept_apart_from_active_ones() {
        let var = "/var/lib/selinux";
        let exec = module_host(
            "targeted",
            None,
            &[
                (var, "100", &["apache", "base"]),
                (var, "200", &["container"]),
                (var, "400", &["myapp", "other"]),
                (var, "500", &["override"]),
                (
                    var,
                    "disabled",
                    &["apache", "container", "myapp", "override"],
                ),
            ],
        );
        let (section, warnings) = inspect_with(&exec);
        // A disabled local module is not listed as active.
        assert_eq!(module_names(&section), ["other"]);
        assert_eq!(
            section.disabled_modules,
            [
                DisabledModule {
                    name: "apache".into(),
                    origin: ModuleOrigin::Packaged,
                },
                DisabledModule {
                    name: "container".into(),
                    origin: ModuleOrigin::Packaged,
                },
                DisabledModule {
                    name: "myapp".into(),
                    origin: ModuleOrigin::Local,
                },
                DisabledModule {
                    name: "override".into(),
                    origin: ModuleOrigin::Local,
                },
            ]
        );
        assert!(
            !warnings.iter().any(|w| w.message.contains("modules")),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_store_without_a_disabled_directory_has_no_disabled_modules() {
        let exec = module_host("targeted", None, &[("/var/lib/selinux", "400", &["myapp"])]);
        let (section, warnings) = inspect_with(&exec);
        assert_eq!(module_names(&section), ["myapp"]);
        assert!(section.disabled_modules.is_empty());
        assert!(
            !warnings.iter().any(|w| w.message.contains("modules")),
            "{warnings:?}"
        );
    }

    // ---- Test 7c: module directories read in full or reported ----

    #[test]
    fn a_module_directory_read_part_way_is_reported() {
        let modules = "/var/lib/selinux/targeted/active/modules";
        let layout: &[(&str, &str, &[&str])] = &[
            ("/var/lib/selinux", "400", &["myapp"]),
            ("/var/lib/selinux", "disabled", &["apache"]),
        ];
        // (directory that fails part way, what is still listed, how the
        // warning names it)
        let cases: &[(String, &[&str], &str)] = &[
            (modules.to_string(), &[], "modules/ in"),
            (format!("{modules}/400"), &[], "the priority 400 modules in"),
            (format!("{modules}/disabled"), &[], "modules/disabled/ in"),
        ];
        for (dir, custom, place) in cases {
            let exec = module_host("targeted", None, layout)
                .with_dir_iteration_error(dir, std::io::ErrorKind::PermissionDenied);
            let (section, warnings) = inspect_with(&exec);
            assert_eq!(module_names(&section), *custom, "{dir}");
            // The modules on this host are not known: a fleet merge must
            // not read that as none.
            assert_eq!(
                section.module_inventory,
                ModuleInventory::Incomplete,
                "{dir}"
            );
            assert!(
                warnings
                    .iter()
                    .any(|w| w.message.contains("not read") && w.message.contains(place)),
                "{dir}: {warnings:?}"
            );
        }

        // A disabled/ that cannot be opened at all is reported too.
        let exec = module_host("targeted", None, layout).with_dir_error(
            &format!("{modules}/disabled"),
            std::io::ErrorKind::PermissionDenied,
        );
        let (section, warnings) = inspect_with(&exec);
        assert!(section.custom_modules.is_empty());
        assert!(section.disabled_modules.is_empty());
        assert!(
            warnings
                .iter()
                .any(|w| w.message.contains("modules/disabled/ in")),
            "{warnings:?}"
        );
    }

    /// A store inventory read only in part cannot say which copy of a
    /// module is in effect, or whether the module is turned off, so no
    /// custom module is recorded from it: with `myapp` at 400 and 500 and
    /// the 500 directory unreadable, the 400 copy would read as the one in
    /// effect; with `myapp` in an unreadable `disabled/`, it would read as
    /// on. Each failure, an open or a listing cut short, withholds the
    /// custom modules with one warning saying why. Names read from a
    /// readable `disabled/` are still recorded.
    #[test]
    fn an_incomplete_store_inventory_withholds_custom_modules() {
        let var = "/var/lib/selinux";
        let modules = "/var/lib/selinux/targeted/active/modules";
        let withheld = format!(
            "SELinux custom policy modules withheld: the module inventory of {} was not \
             read in full, so which modules are in effect is not known",
            PolicyStore::LABEL
        );
        /// `(store_root, priority, module names)`, as [`module_host`] takes.
        type Layout<'a> = &'a [(&'a str, &'a str, &'a [&'a str])];
        let shadowed: Layout = &[
            (var, "400", &["myapp", "other"]),
            (var, "500", &["myapp"]),
            (var, "disabled", &["gone"]),
        ];
        let turned_off: Layout = &[
            (var, "400", &["myapp", "other"]),
            (var, "disabled", &["myapp"]),
        ];
        // (case, layout, unreadable directory, disabled names still
        // recorded)
        let cases: [(&str, Layout, String, &[&str]); 2] = [
            (
                "a higher priority not read",
                shadowed,
                format!("{modules}/500"),
                &["gone"],
            ),
            (
                "disabled/ not read",
                turned_off,
                format!("{modules}/disabled"),
                &[],
            ),
        ];
        for (case, layout, dir, still_disabled) in cases {
            let failing = [
                module_host("targeted", None, layout)
                    .with_dir_error(&dir, std::io::ErrorKind::PermissionDenied),
                module_host("targeted", None, layout)
                    .with_dir_iteration_error(&dir, std::io::ErrorKind::PermissionDenied),
            ];
            for exec in failing {
                let (section, warnings) = inspect_with(&exec);
                assert!(
                    section.custom_modules.is_empty(),
                    "{case}: {:?}",
                    module_names(&section)
                );
                assert_eq!(
                    section.module_inventory,
                    ModuleInventory::Incomplete,
                    "{case}"
                );
                let disabled: Vec<&str> = section
                    .disabled_modules
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect();
                assert_eq!(disabled, still_disabled, "{case}");
                assert!(
                    warnings.iter().any(|w| w.message == withheld),
                    "{case}: {warnings:?}"
                );
            }
            // Read in full, the same store records `other`, and `myapp`
            // unless it is turned off.
            let (section, _) = inspect_with(&module_host("targeted", None, layout));
            assert!(module_names(&section).contains(&"other"), "{case}");
            assert_eq!(
                section.module_inventory,
                ModuleInventory::Complete,
                "{case}"
            );
        }
    }

    /// The walk reads the store in many steps, and a `semodule`
    /// transaction can replace the active store between two of them, so
    /// every read can succeed and still mix two store generations. The
    /// store's `commit_num`, which libsemanage rewrites at every commit, is
    /// read before and after: changed, missing or unreadable, the custom
    /// modules are withheld. A `disabled/` the listing named and a later
    /// read did not find was removed in the same way, so it is a read
    /// failure, not "nothing disabled".
    #[test]
    fn a_store_changed_during_the_walk_withholds_custom_modules() {
        let var = "/var/lib/selinux";
        let active = "/var/lib/selinux/targeted/active";
        let commit_num = format!("{active}/commit_num");
        let label = PolicyStore::LABEL;
        let withheld = format!(
            "SELinux custom policy modules withheld: the module inventory of {label} was not \
             read in full, so which modules are in effect is not known"
        );
        let layout: &[(&str, &str, &[&str])] =
            &[(var, "400", &["myapp"]), (var, "disabled", &["gone"])];
        let host = || module_host("targeted", None, layout);
        let cases = [
            (
                "committed during the walk",
                host().with_file_rewritten_after_read(&commit_num, "8"),
                format!(
                    "SELinux custom policy modules not read: {label} was committed to while \
                     they were read"
                ),
            ),
            (
                "no commit_num",
                host().with_file_error(&commit_num, std::io::ErrorKind::NotFound),
                format!(
                    "SELinux custom policy modules not read: commit_num in {label}: entity not found"
                ),
            ),
            (
                "commit_num unreadable",
                host().with_file_error(&commit_num, std::io::ErrorKind::PermissionDenied),
                format!(
                    "SELinux custom policy modules not read: commit_num in {label}: \
                     permission denied"
                ),
            ),
            (
                "disabled/ listed, then gone",
                host().with_dir_error(
                    &format!("{active}/modules/disabled"),
                    std::io::ErrorKind::NotFound,
                ),
                format!(
                    "SELinux disabled policy modules not read: modules/disabled/ in {label}: \
                     entity not found"
                ),
            ),
        ];
        for (case, exec, why) in cases {
            let (section, warnings) = inspect_with(&exec);
            assert!(
                section.custom_modules.is_empty(),
                "{case}: {:?}",
                module_names(&section)
            );
            assert_eq!(
                section.module_inventory,
                ModuleInventory::Incomplete,
                "{case}"
            );
            let messages: Vec<&str> = warnings.iter().map(|w| w.message.as_str()).collect();
            assert!(messages.contains(&why.as_str()), "{case}: {messages:?}");
            assert!(
                messages.contains(&withheld.as_str()),
                "{case}: {messages:?}"
            );
        }

        // One generation from start to end: `myapp` is recorded.
        let (section, warnings) = inspect_with(&host());
        assert_eq!(module_names(&section), ["myapp"]);
        assert_eq!(section.module_inventory, ModuleInventory::Complete);
        assert!(
            !warnings.iter().any(|w| w.message.contains("modules")),
            "{warnings:?}"
        );
    }

    /// libsemanage reads a priority directory's name as a number from 1 to
    /// 999 and builds its path back with `%03u`, so the only directories
    /// it reads modules from are `001` to `999`. inspectah reads only those
    /// as priorities, a conservative rule: libsemanage reads `0400` as 400
    /// and reopens `400`, so its listing can succeed, but `000` is no local
    /// priority, and `000/ghost` must not be carried either way. Any other
    /// entry of `modules/` but `disabled` and hidden ones withholds the
    /// custom modules, with a warning naming it, escaped. A hidden entry is
    /// passed over.
    #[test]
    fn a_priority_libsemanage_does_not_read_withholds_custom_modules() {
        let var = "/var/lib/selinux";
        let label = PolicyStore::LABEL;
        for bad in ["000", "1000", "50", "0400", "tmp", "4\n0"] {
            let layout: &[(&str, &str, &[&str])] =
                &[(var, "400", &["myapp"]), (var, bad, &["ghost"])];
            let (section, warnings) = inspect_with(&module_host("targeted", None, layout));
            assert!(
                section.custom_modules.is_empty(),
                "{bad:?}: {:?}",
                module_names(&section)
            );
            assert_eq!(
                section.module_inventory,
                ModuleInventory::Incomplete,
                "{bad:?}"
            );
            let named = format!(
                "SELinux custom policy modules not read: modules/ in {label} holds \"{}\", \
                 which is not a priority libsemanage reads (001 to 999)",
                bad.escape_debug()
            );
            assert!(
                warnings.iter().any(|w| w.message == named),
                "{bad:?}: {warnings:?}"
            );
        }

        let layout: &[(&str, &str, &[&str])] = &[
            (var, "001", &["low"]),
            (var, "400", &["myapp"]),
            (var, "999", &["top"]),
            (var, ".cache", &["ghost"]),
        ];
        let (section, warnings) = inspect_with(&module_host("targeted", None, layout));
        assert_eq!(module_names(&section), ["low", "myapp", "top"]);
        assert_eq!(section.module_inventory, ModuleInventory::Complete);
        assert!(
            !warnings.iter().any(|w| w.message.contains("modules")),
            "{warnings:?}"
        );
    }

    // ---- Test 7d: the configured store path reaches no warning ----

    /// The store's path comes from `semanage.conf` and `/etc/selinux/config`,
    /// and a value in either runs to the end of its line, so an operator's
    /// note after it is part of the value. A policy type with a note is no
    /// CIL name, so the config parser refuses it with a warning that names
    /// only the key, and the store is read under the default type; a
    /// `store-root` with a note is part of the path. Every warning about the
    /// store names it by [`PolicyStore::LABEL`] and an error by its kind,
    /// never by the path, which an I/O error's text also carries: warnings
    /// are not redacted.
    #[test]
    fn store_warnings_never_carry_the_configured_path() {
        const ROOT_SENTINEL: &str = "inspectah-sentinel-credential-1e5a";
        const TYPE_SENTINEL: &str = "inspectah-sentinel-credential-6d0c";
        let config = format!("SELINUX=enforcing\nSELINUXTYPE=targeted # {TYPE_SENTINEL}\n");
        let root = format!("/var/lib/selinux # password={ROOT_SENTINEL}");
        let conf = format!("store-root = {root}\n");
        let store = format!("{root}/targeted/active");
        let label = PolicyStore::LABEL;
        let type_refused = ConfigWarning::PolicyTypeNotCilName.to_string();

        // A store that is not there: the modules and booleans.local.
        let missing = MockExecutor::new()
            .with_file("/etc/selinux/config", &config)
            .with_file("/etc/selinux/semanage.conf", &conf);
        // One that is there, with a priority directory, disabled/ and a
        // booleans.local line that do not read.
        let unreadable = module_host(
            "targeted",
            Some(&conf),
            &[(&root, "400", &["myapp"]), (&root, "disabled", &[])],
        )
        .with_file("/etc/selinux/config", &config)
        .with_dir(&store, vec!["modules", "booleans.local"])
        .with_file(&format!("{store}/booleans.local"), "virt_use_nfs=maybe\n")
        .with_dir_iteration_error(
            &format!("{store}/modules/400"),
            std::io::ErrorKind::PermissionDenied,
        )
        .with_dir_error(
            &format!("{store}/modules/disabled"),
            std::io::ErrorKind::PermissionDenied,
        );
        let cases = [
            (
                "missing",
                missing,
                vec![
                    type_refused.clone(),
                    format!(
                        "SELinux custom policy modules not read: modules/ in {label}: \
                         entity not found"
                    ),
                    format!(
                        "SELinux booleans set with setsebool -P not read: booleans.local in \
                         {label} is not readable and semanage boolean -l -C failed"
                    ),
                ],
            ),
            (
                "unreadable",
                unreadable,
                vec![
                    type_refused.clone(),
                    format!(
                        "SELinux custom policy modules not read: the priority 400 modules in \
                         {label}: permission denied"
                    ),
                    format!(
                        "SELinux disabled policy modules not read: modules/disabled/ in \
                         {label}: permission denied"
                    ),
                    format!(
                        "SELinux custom policy modules withheld: the module inventory of \
                         {label} was not read in full, so which modules are in effect is \
                         not known"
                    ),
                    format!(
                        "SELinux booleans.local lines not read in {label}: \
                         line 1 (the value is not 0, 1, true or false)"
                    ),
                ],
            ),
        ];
        for (case, exec, expected) in cases {
            let (_, warnings) = inspect_with(&exec);
            let messages: Vec<&str> = warnings.iter().map(|w| w.message.as_str()).collect();
            assert_eq!(messages, expected, "{case}");
            let json = serde_json::to_string(&warnings).expect("the warnings serialize");
            for sentinel in [ROOT_SENTINEL, TYPE_SENTINEL] {
                assert!(!json.contains(sentinel), "{case}: {json}");
            }
        }
    }

    // ---- Test 8: persistent booleans come from the policy store ----

    /// The active store on a package-mode host.
    const VAR_STORE: &str = "/var/lib/selinux/targeted/active";

    /// `booleans.local` as libsemanage writes it.
    const BOOLEANS_LOCAL_FILE: &str = "# This file is auto-generated by libsemanage\n\
         # Do not edit directly.\n\
         \n\
         virt_use_nfs=1\n\
         httpd_can_network_connect=1\n\
         ftpd_full_access=0\n";

    /// `semanage boolean -l` without `-C` on the same host after a
    /// runtime-only `setsebool container_manage_cgroup on`: the two
    /// persistent changes print equal columns, the runtime one does not.
    const SEMANAGE_BOOLEAN_L: &str = "\
SELinux boolean                State  Default Description\n\
\n\
container_manage_cgroup        (on   ,  off)  Allow container to manage cgroup\n\
httpd_can_network_connect      (on   ,   on)  Allow httpd to can network connect\n\
virt_use_nfs                   (on   ,   on)  Allow virt to use nfs\n";

    fn boolean(name: &str, value: bool) -> SelinuxBoolean {
        SelinuxBoolean {
            name: name.into(),
            value,
        }
    }

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    /// A configured targeted host, its store at `store` holding `local`
    /// as `booleans.local` when given, with a runtime-only change visible
    /// to `semanage boolean -l` and in sysfs.
    fn boolean_host(store: Option<&str>, local: Option<&str>) -> MockExecutor {
        let mut exec = MockExecutor::new()
            .with_file(
                "/etc/selinux/config",
                "SELINUX=enforcing\nSELINUXTYPE=targeted\n",
            )
            .with_command("chroot / semanage boolean -l", ok(SEMANAGE_BOOLEAN_L))
            .with_dir("/sys/fs/selinux/booleans", vec!["container_manage_cgroup"])
            .with_file("/sys/fs/selinux/booleans/container_manage_cgroup", "1 1");
        if let Some(store) = store {
            exec = exec.with_dir(store, vec!["modules"]);
            if let Some(local) = local {
                exec = exec.with_file(&format!("{store}/booleans.local"), local);
            }
        }
        exec
    }

    #[test]
    fn persistent_booleans_are_read_from_booleans_local() {
        let (section, warnings) =
            inspect_with(&boolean_host(Some(VAR_STORE), Some(BOOLEANS_LOCAL_FILE)));
        // In the file's order; a persistent `off` is carried too. The
        // runtime-only change is not.
        assert_eq!(
            section.boolean_overrides,
            [
                boolean("virt_use_nfs", true),
                boolean("httpd_can_network_connect", true),
                boolean("ftpd_full_access", false),
            ]
        );
        assert!(
            !warnings.iter().any(|w| w.message.contains("booleans")),
            "{warnings:?}"
        );
    }

    #[test]
    fn booleans_local_follows_a_relocated_store() {
        let exec = boolean_host(
            Some("/etc/selinux/targeted/active"),
            Some("httpd_can_network_relay=1\n"),
        )
        .with_file("/etc/selinux/semanage.conf", "store-root=/etc/selinux\n");
        let (section, _) = inspect_with(&exec);
        assert_eq!(
            section.boolean_overrides,
            [boolean("httpd_can_network_relay", true)]
        );
    }

    /// Two populated stores that set different booleans: the one
    /// `semanage.conf` names last is read, quoted or not.
    #[test]
    fn booleans_local_follows_the_last_store_root_assignment() {
        let confs = [
            "store-root=\"/etc/selinux\"\n",
            "store-root=/var/lib/selinux\nstore-root=/etc/selinux\n",
        ];
        for conf in confs {
            let exec = boolean_host(Some(VAR_STORE), Some("stale_boolean=1\n"))
                .with_dir("/etc/selinux/targeted/active", vec!["modules"])
                .with_file(
                    "/etc/selinux/targeted/active/booleans.local",
                    "httpd_can_network_relay=0\n",
                )
                .with_file("/etc/selinux/semanage.conf", conf);
            let (section, _) = inspect_with(&exec);
            assert_eq!(
                section.boolean_overrides,
                [boolean("httpd_can_network_relay", false)],
                "{conf:?}"
            );
        }
    }

    #[test]
    fn a_store_without_booleans_local_has_no_persistent_booleans() {
        let (section, warnings) = inspect_with(&boolean_host(Some(VAR_STORE), None));
        assert!(section.boolean_overrides.is_empty());
        assert!(
            !warnings.iter().any(|w| w.message.contains("booleans")),
            "{warnings:?}"
        );
    }

    #[test]
    fn parse_booleans_local_accepts_what_libsemanage_reads() {
        let (booleans, faults) = parse_booleans_local(
            "# header\n a = 1 \nb=true\nc=FALSE\nd=0\ne=2\n=1\nnot a boolean\n*=1\n",
        );
        assert_eq!(
            booleans,
            [
                boolean("a", true),
                boolean("b", true),
                boolean("c", false),
                boolean("d", false),
            ]
        );
        assert_eq!(
            faults,
            [
                (6, BooleanLineFault::Value),
                (7, BooleanLineFault::Name),
                (8, BooleanLineFault::NoAssignment),
                (9, BooleanLineFault::Name),
            ]
        );
    }

    /// A line the parser cannot read is reported by its number and why,
    /// never by its text: a warning is not redacted, and the line can
    /// hold anything.
    #[test]
    fn an_unreadable_booleans_local_line_is_reported_without_its_text() {
        const SENTINEL: &str = "inspectah-sentinel-credential-7c2d";
        let (section, warnings) = inspect_with(&boolean_host(
            Some(VAR_STORE),
            Some(&format!(
                "virt_use_nfs=1\nvirt_use_samba=maybe\napi_token={SENTINEL}\n{SENTINEL}\n"
            )),
        ));
        assert_eq!(section.boolean_overrides, [boolean("virt_use_nfs", true)]);
        let messages: Vec<&str> = warnings
            .iter()
            .map(|w| w.message.as_str())
            .filter(|m| m.contains("booleans"))
            .collect();
        assert_eq!(
            messages,
            [format!(
                "SELinux booleans.local lines not read in {}: \
                 line 2 (the value is not 0, 1, true or false), \
                 line 3 (the value is not 0, 1, true or false), \
                 line 4 (no name=value assignment)",
                PolicyStore::LABEL
            )
            .as_str()]
        );
        let json = serde_json::to_string(&warnings).expect("the warnings serialize");
        assert!(!json.contains(SENTINEL), "{json}");
        assert!(!json.contains("maybe"), "{json}");
    }

    // ---- Test 9: without a readable store ----

    #[test]
    fn without_a_store_semanage_local_list_supplies_the_persistent_value() {
        // `-l -C` prints (running, persistent); the persistent value wins.
        let exec = boolean_host(None, None).with_command(
            "chroot / semanage boolean -l -C",
            ok("\
SELinux boolean                State  Default Description\n\
\n\
httpd_can_network_connect      (on   ,   on)  Allow httpd to can network connect\n\
virt_use_nfs                   (on   ,  off)  Allow virt to use nfs\n"),
        );
        let (section, _) = inspect_with(&exec);
        assert_eq!(
            section.boolean_overrides,
            [
                boolean("httpd_can_network_connect", true),
                boolean("virt_use_nfs", false),
            ]
        );
    }

    #[test]
    fn without_a_store_or_semanage_the_section_degrades() {
        let exec = boolean_host(None, None);
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        match SelinuxInspector::new().inspect(&ctx, &NullProgress) {
            Err(InspectorError::Degraded { partial, reason }) => {
                assert!(reason.contains("persistent SELinux booleans"), "{reason}");
                assert!(
                    partial
                        .warnings
                        .iter()
                        .any(|w| w.message.contains("setsebool -P not read")),
                    "{:?}",
                    partial.warnings
                );
                // The runtime-only change in sysfs is not a substitute.
                let SectionData::Selinux(section) = partial.section else {
                    panic!("expected the SELinux section");
                };
                assert!(section.boolean_overrides.is_empty());
            }
            other => panic!("expected a degraded section, got {other:?}"),
        }
    }

    // ---- Test 10: test_fcontext_rules_parsed ----

    #[test]
    fn test_fcontext_rules_parsed() {
        let fcontext_output = "\
SELinux fcontext                                   type               Context\n\
\n\
/opt/myapp(/.*)?                                   all files          system_u:object_r:httpd_sys_content_t:s0\n\
/srv/data(/.*)?                                    all files          system_u:object_r:nfs_t:s0\n\
/var/lib/mydb(/.*)?                                all files          system_u:object_r:mysqld_db_t:s0\n";

        let host_root = "/";
        let exec = MockExecutor::new()
            .with_command(
                "getenforce",
                ExecResult {
                    stdout: "Enforcing\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/etc/selinux/config",
                "SELINUX=enforcing\nSELINUXTYPE=targeted\n",
            )
            .with_command(
                &format!("chroot {host_root} semanage fcontext -l -C"),
                ExecResult {
                    stdout: fcontext_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(section.fcontext_rules.len(), 3);
        fn spec(rule: &FcontextRule) -> &str {
            match rule {
                FcontextRule::Label { spec, .. } => spec.as_str(),
                other => panic!("expected Label, got {other:?}"),
            }
        }
        assert_eq!(spec(&section.fcontext_rules[0]), "/opt/myapp(/.*)?");
        assert_eq!(spec(&section.fcontext_rules[1]), "/srv/data(/.*)?");
        assert_eq!(spec(&section.fcontext_rules[2]), "/var/lib/mydb(/.*)?");
        assert_eq!(section.fcontext_source, FcontextSource::SemanageList);
    }

    // ---- Test 11: ports.local lines ----

    /// The RHEL 10.3 base's `file_contexts.subs_dist`, as recorded: its
    /// comment header and interleaved comments are skipped, and every
    /// other line, those separated by a run of spaces and the extra
    /// `/var/lib/selinux /etc/selinux`, `/var/etc /etc` and `/var/opt /opt`
    /// lines among them, is an equivalence.
    #[test]
    fn subs_line_reads_the_rhel10_subs_dist() {
        let recorded =
            include_str!("../../../../testdata/fixtures/selinux/base-10.3/file_contexts.subs_dist");
        let rules: Vec<FcontextRule> = recorded
            .lines()
            .filter_map(parse_file_contexts_subs_line)
            .collect();
        assert_eq!(rules.len(), 31);
        let pairs: Vec<(&str, &str)> = rules
            .iter()
            .map(|rule| match rule {
                FcontextRule::Equivalence {
                    subject,
                    labeled_like,
                    ..
                } => (subject.as_str(), labeled_like.as_str()),
                other => panic!("not an equivalence: {other:?}"),
            })
            .collect();
        for pair in [
            ("/var/lib/selinux", "/etc/selinux"),
            ("/var/etc", "/etc"),
            ("/var/opt", "/opt"),
            ("/home-inst", "/home"),
        ] {
            assert!(pairs.contains(&pair), "{pair:?}");
        }
    }

    /// `ports.local` as libsemanage writes it, and the lines it does not
    /// write, which are reported by number.
    #[test]
    fn parse_ports_local_reads_portcon_lines() {
        let text = "\
# This file is auto-generated by libsemanage
# Do not edit directly.

portcon tcp 8081 system_u:object_r:http_port_t:s0
portcon udp 5353 system_u:object_r:howl_port_t:s0
portcon tcp 9000-9010 system_u:object_r:http_port_t:s0
portcon tcp 7000 - 7010 system_u:object_r:http_port_t:s0
portcon sctp 2905 system_u:object_r:sctp_app_port_t
portcon tcp 70000 system_u:object_r:http_port_t:s0
portcon tcp 80 system_u:object_r
portcon TCP 80 system_u:object_r:http_port_t:s0
portcon tcp 80 system_u:object_r:http_port_t:s0 extra
portcon tcp 80 81 system_u:object_r:http_port_t:s0
portcon tcp 80 - x system_u:object_r:http_port_t:s0
netifcon eth0 system_u:object_r:netif_t:s0 system_u:object_r:netif_t:s0
";
        let (labels, faults) = parse_ports_local(text);
        let got: Vec<(&str, &str, &str)> = labels
            .iter()
            .map(|l| (l.protocol.as_str(), l.port.as_str(), l.label_type.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("tcp", "8081", "http_port_t"),
                ("udp", "5353", "howl_port_t"),
                ("tcp", "9000-9010", "http_port_t"),
                ("tcp", "7000-7010", "http_port_t"),
                ("sctp", "2905", "sctp_app_port_t"),
            ]
        );
        assert!(labels.iter().all(|l| l.disposition.is_included()));
        assert_eq!(faults, [9, 10, 11, 12, 13, 14, 15]);
    }

    // ---- Test 11b: which copy of a module is in effect ----

    /// The highest priority of a name is in effect; a disabled name has no
    /// copy in effect; a local copy below the one in effect is shadowed,
    /// a packaged one below a packaged one is not.
    #[test]
    fn modules_in_effect_follows_libsemanage() {
        let entries: Vec<(u16, String)> = [
            (100, "base"),
            (100, "apache"),
            (200, "apache"),
            (150, "web"),
            (200, "web"),
            (300, "app"),
            (400, "app"),
            (200, "tool"),
            (500, "tool"),
            (400, "off"),
            (200, "off"),
        ]
        .into_iter()
        .map(|(p, n)| (p, n.to_string()))
        .collect();
        let disabled = BTreeSet::from(["off".to_string()]);
        let effect = modules_in_effect(&entries, &disabled);
        assert_eq!(
            effect.in_effect,
            BTreeMap::from(
                [
                    ("apache", 200),
                    ("app", 400),
                    ("base", 100),
                    ("tool", 500),
                    ("web", 200)
                ]
                .map(|(n, p)| (n.to_string(), p))
            )
        );
        assert_eq!(
            effect.shadowed,
            [("app".to_string(), 300, 400), ("web".to_string(), 150, 200)]
        );
    }

    // ---- Test 16: test_fips_mode_enabled ----

    #[test]
    fn test_fips_mode_enabled() {
        let exec = MockExecutor::new()
            .with_command(
                "getenforce",
                ExecResult {
                    stdout: "Enforcing\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file("/proc/sys/crypto/fips_enabled", "1\n");

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(section.fips_mode, Some(true));
    }

    // ---- Test 17: test_fips_mode_disabled ----

    #[test]
    fn test_fips_mode_disabled() {
        let exec = MockExecutor::new()
            .with_command(
                "getenforce",
                ExecResult {
                    stdout: "Enforcing\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file("/proc/sys/crypto/fips_enabled", "0\n");

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let section = extract_section(&result);
        assert_eq!(section.fips_mode, Some(false));
    }

    /// A missing `fips_enabled` records FIPS off; any other read error
    /// records it as not read, with a warning naming the file.
    #[test]
    fn fips_read_error_other_than_missing_is_not_read() {
        let cases: &[(Option<std::io::ErrorKind>, Option<bool>)] = &[
            (None, Some(false)),
            (Some(std::io::ErrorKind::PermissionDenied), None),
            (Some(std::io::ErrorKind::InvalidData), None),
        ];
        for &(error, want) in cases {
            let mut exec = MockExecutor::new();
            if let Some(kind) = error {
                exec = exec.with_file_error(FIPS_ENABLED_PATH, kind);
            }
            let mut section = SelinuxSection::default();
            let mut warnings = Vec::new();
            collect_fips_mode(&exec, &mut section, &mut warnings);
            assert_eq!(section.fips_mode, want, "{error:?}");
            let fips_warnings: Vec<_> = warnings
                .iter()
                .filter(|w| w.message.contains(FIPS_ENABLED_PATH))
                .collect();
            assert_eq!(
                fips_warnings.len(),
                usize::from(want.is_none()),
                "{error:?}"
            );
        }
    }

    // ---- Test 18: test_selinux_empty_system ----

    #[test]
    fn test_selinux_empty_system() {
        // No SELinux, no FIPS -> minimal section
        let exec = MockExecutor::new();

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        // Should be degraded since getenforce fails and sysfs unavailable,
        // plus semanage unavailable
        let section = extract_section(&result);
        assert_eq!(section.mode, SelinuxModes::default());
        assert!(section.custom_modules.is_empty());
        assert!(section.boolean_overrides.is_empty());
        assert!(section.fcontext_rules.is_empty());
        assert_eq!(section.fips_mode, Some(false));
        assert!(section.port_labels.is_empty());
    }

    // ---- Additional: RPM state None -> Failed ----

    #[test]
    fn test_rpm_state_none_returns_failed() {
        let exec = MockExecutor::new();
        let source = test_source_system();
        let inspector = SelinuxInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        match result {
            Err(InspectorError::Failed { reason }) => {
                assert!(
                    reason.contains("RPM prerequisite"),
                    "expected RPM prerequisite message, got: {reason}"
                );
            }
            other => panic!("expected Failed error for None rpm_state, got: {other:?}"),
        }
    }

    // ---- Helper: extract section from Ok or Degraded ----

    /// The single host's mode facts.
    fn host_mode(section: &SelinuxSection) -> &HostSelinuxMode {
        match &section.mode {
            SelinuxModes::Host(host) => host,
            other => panic!("expected one host's mode facts, got {other:?}"),
        }
    }

    fn extract_section(result: &Result<InspectorOutput, InspectorError>) -> &SelinuxSection {
        match result {
            Ok(output) => {
                if let SectionData::Selinux(ref section) = output.section {
                    section
                } else {
                    panic!("expected Selinux section in Ok result");
                }
            }
            Err(InspectorError::Degraded { partial, .. }) => {
                if let SectionData::Selinux(ref section) = partial.section {
                    section
                } else {
                    panic!("expected Selinux section in Degraded result");
                }
            }
            Err(e) => panic!("unexpected error: {e}"),
        }
    }
}
