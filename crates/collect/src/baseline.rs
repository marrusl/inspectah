//! Baseline extraction: pulls a container image (or uses the copy already
//! in local storage) and reads, via nsenter + podman, the installed RPM
//! package list and the base facts: release, accounts, directories, the
//! weak-dependency setting, the SELinux configuration and local policy
//! store, and the locale settings.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use base64::Engine;
use inspectah_core::baseline::{
    BaseAccounts, BaseLogin, BaseModule, BasePath, BaseSelinux, BaselineData, BaselinePackageEntry,
    NormalizedImageRef, PortLabelKey,
};
use inspectah_core::cmdline::{kernel_args, kernel_name_eq};
use inspectah_core::locale::{LOCALE_CONF_PATH, LocaleSettings};
use inspectah_core::selinux_config::parse_selinux_config;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::Mode;
use inspectah_core::types::selinux::{CilDigest, FcontextRule, is_module_name};
use inspectah_core::types::warnings::Warning;

use crate::inspectors::selinux::{
    BOOLEANS_LOCAL, DEFAULT_POLICY_TYPE, DEFAULT_STORE_ROOT, ModulesEntry, PORTS_LOCAL,
    SELINUX_CONFIG_PATH, SEMANAGE_CONF, decode_module_cil, is_local_priority, modules_entry,
    modules_in_effect, parse_booleans_local, parse_file_contexts_local_line,
    parse_file_contexts_subs_line, parse_ports_local, priority_dir, store_root_from_conf,
};

/// Errors that can occur during baseline extraction.
#[derive(Debug, thiserror::Error)]
pub enum ExtractionError {
    #[error(
        "podman is not installed. inspectah requires podman to use container images.\nInstall it with: sudo dnf install podman"
    )]
    PodmanNotFound,
    /// `podman pull` failed. `reason` is how it ended
    /// ([`exec_outcome`]), never its stderr: that can carry registry
    /// credentials, and the caller reads the pull's output from its own
    /// line callback to classify the failure.
    #[error("failed to pull image {image_ref}: {reason}")]
    PullFailed { image_ref: String, reason: String },
    /// A container step failed after the image was in hand. `image_source`
    /// says whether a pull ran, so a failure on a stored image is not
    /// reported as a registry problem. `reason` is fixed text naming what
    /// failed and how the command ended, never the command's stderr.
    #[error("{step} failed on baseline image {image_ref} ({}): {reason}", image_source.describe())]
    ContainerFailed {
        step: ContainerStep,
        image_ref: String,
        image_source: ImageSource,
        reason: String,
    },
    #[error("failed to capture image digest: {0}")]
    DigestFailed(String),
}

/// The container step of baseline extraction, after the image is in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerStep {
    /// `podman create` of the baseline container.
    Create,
    /// `podman start` of the baseline container.
    Start,
    /// A `podman exec` in the baseline container: `rpm -qa` or one of the
    /// base-fact reads after it.
    Exec,
}

impl std::fmt::Display for ContainerStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Create => "podman create",
            Self::Start => "podman start",
            Self::Exec => "podman exec",
        })
    }
}

/// Where the baseline image came from on this scan.
///
/// Reported to the caller so the terminal can say whether the baseline is a
/// fresh pull or a stored copy that may be older than the registry's build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageSource {
    /// Already in local podman storage; no pull ran.
    Local,
    /// Pulled from the registry during this scan.
    Pulled,
}

impl ImageSource {
    /// Short phrase for error messages: where the image came from.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Local => "already in local storage, not pulled",
            Self::Pulled => "pulled during this scan",
        }
    }
}

/// A successful baseline extraction: the snapshot data plus where the image
/// came from. The source is kept out of [`BaselineData`] because that type is
/// serialized into the snapshot, and provenance here is terminal-only.
#[derive(Debug)]
pub struct ExtractedBaseline {
    /// Baseline package data recorded in the snapshot.
    pub data: BaselineData,
    /// Whether the image was used from local storage or pulled.
    pub source: ImageSource,
    /// Scan warnings about the base facts: base entries left out because
    /// inspectah cannot hold them, by count.
    pub warnings: Vec<Warning>,
}

/// `find -printf` format for a base path record: type, octal mode,
/// numeric uid and gid, link target (empty for a directory) and the path,
/// with a NUL after every field, the last included. `find` expands the
/// `\0` escape itself. A path or link target can hold a tab or a newline
/// but never a NUL, so NUL framing cannot split one name into two
/// records.
const PATH_RECORD_FORMAT: &str = "%y\\0%m\\0%U\\0%G\\0%l\\0%p\\0";

/// Fields in one [`PATH_RECORD_FORMAT`] record.
const PATH_RECORD_FIELDS: usize = 6;

/// Directories and directory links under `/etc`, `/opt` and `/usr/local`,
/// one file system each (spec § 6.2 row 3).
const FIND_BASE_DIRECTORIES: &[&str] = &[
    "find",
    "/etc",
    "/opt",
    "/usr/local",
    "-xdev",
    "(",
    "-type",
    "d",
    "-o",
    "(",
    "-type",
    "l",
    "-xtype",
    "d",
    ")",
    ")",
    "-printf",
    PATH_RECORD_FORMAT,
];

/// Every link directly under `/`, each recorded as a directory link
/// (spec § 6.2 row 3). There is no `-xtype d` filter: a dangling link is
/// kept, because its target is made at boot. In the base image `/var` and
/// `/run` are nearly empty, so `/srv -> var/srv`, `/home -> var/home`,
/// `/mnt -> var/mnt` and `/media -> run/media` dangle there, and tmpfiles
/// creates each target as a directory when the system boots.
const FIND_TOP_LEVEL_LINKS: &[&str] = &[
    "find",
    "/",
    "-mindepth",
    "1",
    "-maxdepth",
    "1",
    "-type",
    "l",
    "-printf",
    PATH_RECORD_FORMAT,
];

/// The dnf configuration whose `[main]` section holds `install_weak_deps`.
const DNF_CONF: &str = "/etc/dnf/dnf.conf";

/// dnf 4's `install_weak_deps` when `dnf.conf` does not set it.
const DNF_WEAK_DEPS_DEFAULT: bool = true;

/// The `inspector` field of a base-fact scan warning.
const BASELINE_WARNING_SOURCE: &str = "baseline";

/// The nsenter prefix used to enter the host mount/UTS/IPC/net namespaces.
const NSENTER_PREFIX: &[&str] = &["nsenter", "-t", "1", "-m", "-u", "-i", "-n", "--"];

/// Guard that ensures `podman rm -f <container>` runs when dropped.
///
/// The `Drop` impl is best-effort — errors from rm are ignored since
/// we cannot propagate them from `drop()`.
struct CleanupGuard<'a> {
    container_name: Option<String>,
    executor: &'a dyn Executor,
}

impl<'a> CleanupGuard<'a> {
    fn new(executor: &'a dyn Executor) -> Self {
        Self {
            container_name: None,
            executor,
        }
    }

    fn set_container(&mut self, name: String) {
        self.container_name = Some(name);
    }

    /// Disarm the guard (container already cleaned up or never created).
    fn disarm(&mut self) {
        self.container_name = None;
    }
}

impl Drop for CleanupGuard<'_> {
    fn drop(&mut self) {
        if let Some(ref name) = self.container_name {
            let mut args: Vec<&str> = NSENTER_PREFIX.to_vec();
            args.extend_from_slice(&["podman", "rm", "-f", name.as_str()]);
            // Best-effort cleanup — ignore result.
            let _ = self.executor.run(args[0], &args[1..]);
        }
    }
}

/// Build the container name with a timestamp suffix.
fn container_name() -> String {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("inspectah-baseline-{ts}")
}

/// Extract baseline package data from a container image.
///
/// Runs the full extraction sequence: pull (skipped when the image is
/// already in local storage), create, start, exec rpm, cleanup, then
/// inspect the image for digest. The container is always
/// removed when it was successfully created, even on error.
///
/// `on_pull_line` receives `podman pull` stderr only; it is not called when
/// the local image is used. The returned [`ImageSource`] says which happened.
pub fn extract_baseline(
    executor: &dyn Executor,
    normalized_ref: &NormalizedImageRef,
    on_pull_line: &mut dyn FnMut(&str),
) -> Result<ExtractedBaseline, ExtractionError> {
    let image_ref = normalized_ref.as_str();
    let ctr_name = container_name();

    // 0. Verify podman is available before attempting any operations.
    let which_result = run_nsenter(executor, &["which", "podman"]);
    if !which_result.success() {
        return Err(ExtractionError::PodmanNotFound);
    }

    let mut guard = CleanupGuard::new(executor);

    // 1. Use the local image when present, otherwise pull (with per-line
    //    stderr callback for live progress). `podman pull` defaults to
    //    `--policy always` and contacts the registry even when the image is
    //    already stored, so a disconnected host with a `podman load`ed base
    //    image would fail here without the existence check. The check is a
    //    separate command rather than `podman pull --policy missing` so it
    //    does not depend on which podman release added that flag.
    let exists_result = run_nsenter(executor, &["podman", "image", "exists", image_ref]);
    let source = if exists_result.success() {
        ImageSource::Local
    } else {
        let pull_result =
            run_nsenter_with_callback(executor, &["podman", "pull", image_ref], on_pull_line);
        if !pull_result.success() {
            return Err(ExtractionError::PullFailed {
                image_ref: image_ref.to_string(),
                reason: exec_outcome(&pull_result),
            });
        }
        ImageSource::Pulled
    };

    // 2. Create
    let create_result = run_nsenter(
        executor,
        &[
            "podman",
            "create",
            "--name",
            &ctr_name,
            "--entrypoint",
            r#"["sleep","infinity"]"#,
            "--network",
            "none",
            image_ref,
        ],
    );
    if !create_result.success() {
        return Err(container_failed(
            ContainerStep::Create,
            image_ref,
            source,
            &create_result,
        ));
    }
    // Container exists now — arm the guard.
    guard.set_container(ctr_name.clone());

    // 3. Start
    let start_result = run_nsenter(executor, &["podman", "start", &ctr_name]);
    if !start_result.success() {
        // Guard will rm on drop.
        return Err(container_failed(
            ContainerStep::Start,
            image_ref,
            source,
            &start_result,
        ));
    }

    // 4. Exec rpm -qa
    let exec_result = run_nsenter(
        executor,
        &[
            "podman",
            "exec",
            &ctr_name,
            "rpm",
            "-qa",
            "--queryformat",
            "%{NAME}\\t%{EPOCH}\\t%{VERSION}\\t%{RELEASE}\\t%{ARCH}\\n",
        ],
    );
    if !exec_result.success() {
        // Guard will rm on drop.
        return Err(container_failed(
            ContainerStep::Exec,
            image_ref,
            source,
            &exec_result,
        ));
    }

    let packages = parse_nevra_output(&exec_result.stdout);

    // 5. Base facts, in the same container. Any failed read fails the
    //    extraction, and the scan with it, so a snapshot has every base
    //    fact.
    let exec_in_container = |command: &[&str]| -> ExecResult {
        let mut args = vec!["podman", "exec", ctr_name.as_str()];
        args.extend_from_slice(command);
        run_nsenter(executor, &args)
    };
    let in_container = |command: &[&str]| -> Result<String, ExtractionError> {
        let result = exec_in_container(command);
        if result.success() {
            Ok(result.stdout)
        } else {
            // Guard will rm on drop.
            Err(container_failed(
                ContainerStep::Exec,
                image_ref,
                source,
                &result,
            ))
        }
    };
    let release = OsRelease::parse(&in_container(&["cat", "/etc/os-release"])?);
    let passwd = in_container(&["getent", "passwd"])?;
    let group = in_container(&["getent", "group"])?;
    let directories = in_container(FIND_BASE_DIRECTORIES)?;
    let top_level = in_container(FIND_TOP_LEVEL_LINKS)?;
    let dnf_conf = in_container(&["cat", DNF_CONF])?;
    // An absent locale.conf is a base that sets no locale.
    let locale = LocaleSettings::parse(&in_container(&[
        "sh",
        "-c",
        READ_IF_PRESENT,
        "sh",
        LOCALE_CONF_PATH,
    ])?);
    let exec_failed = |reason: String| ExtractionError::ContainerFailed {
        step: ContainerStep::Exec,
        image_ref: image_ref.to_string(),
        image_source: source,
        reason,
    };
    let (selinux, mut warnings) = read_base_selinux(&exec_in_container, &exec_failed)?;

    let (users, refused_users) = parse_getent_ids(&passwd);
    let (groups, refused_groups) = parse_getent_ids(&group);
    let logins = parse_getent_logins(&passwd);
    let members = parse_getent_members(&group);
    let refused_accounts = refused_users + refused_groups;
    if refused_accounts > 0 {
        warnings.push(baseline_warning(format!(
            "{refused_accounts} account entries in the base image were left out of its \
             recorded accounts: inspectah cannot use their names"
        )));
    }
    let (paths, refused_paths) = parse_path_rows(&[&directories, &top_level]);
    if refused_paths > 0 {
        warnings.push(baseline_warning(format!(
            "{refused_paths} path entries in the base image were left out of its recorded \
             directories: inspectah cannot read them"
        )));
    }
    let installs_weak_deps = parse_install_weak_deps(&dnf_conf);

    // 6. Explicit cleanup — disarm guard after successful rm.
    let rm_result = run_nsenter(executor, &["podman", "rm", "-f", &ctr_name]);
    if rm_result.success() {
        guard.disarm();
    }
    // If rm failed, guard will try again in drop — belt and suspenders.

    // 7. Inspect image for digest (on the IMAGE, not container).
    let digest = capture_image_digest(executor, image_ref)?;

    let extracted_at = chrono_now_utc();

    Ok(ExtractedBaseline {
        data: BaselineData {
            image_digest: digest,
            packages,
            extracted_at,
            release,
            accounts: BaseAccounts {
                users,
                groups,
                logins,
                members,
            },
            paths,
            installs_weak_deps,
            selinux,
            locale,
        },
        source,
        warnings,
    })
}

/// The script each base SELinux and locale file read runs, with the path
/// as `$1`: the file's text, or nothing when it is not there. An absent file is
/// none of its kind (spec § 6.2), and `cat` failing on a file that is
/// there still fails the read. The path is an argument, never part of
/// the script, so a store root read from the base cannot change what
/// runs.
const READ_IF_PRESENT: &str = r#"test ! -e "$1" || cat -- "$1""#;

/// The script that lists the store's `modules/` two levels down, with the
/// directory as `$1`: `<priority>/<name>` for each module copy and
/// `disabled/<name>` for each name turned off, each followed by a NUL. No
/// `modules/` is no module.
const LIST_MODULES: &str = r#"test ! -e "$1" || find "$1" -mindepth 2 -maxdepth 2 -printf '%P\0'"#;

/// The script that lists the `.toml` files directly in the base's
/// kargs.d, with the directory as `$1`, each name followed by a NUL. No
/// directory is no file.
const LIST_KARGS: &str =
    r#"test ! -e "$1" || find "$1" -mindepth 1 -maxdepth 1 -name '*.toml' -printf '%f\0'"#;

/// The directory bootc reads an image's kernel arguments from.
const KARGS_D: &str = "/usr/lib/bootc/kargs.d";

/// The kernel arguments that decide the SELinux mode: `selinux=` and
/// `enforcing=`.
const SELINUX_MODE_KARGS: [&str; 2] = ["selinux", "enforcing"];

/// How an extraction failure names the base's policy store.
const BASE_STORE_LABEL: &str = "the base image's active policy store";

/// One bootc kargs.d file: its `kargs`, whatever architectures it matches.
#[derive(serde::Deserialize)]
struct KargsFile {
    #[serde(default)]
    kargs: Vec<String>,
}

/// The base's SELinux configuration and local policy store (spec § 6.2),
/// read in the baseline container through `exec_in_container`, with the
/// scan warnings about lines and entries left out.
///
/// The store is `<store-root>/<policy type>/active`, `store-root` from the
/// base's `semanage.conf` and the policy type from its config, each with
/// the default libsemanage and the host's reading use. Every read either
/// returns or fails the extraction through `exec_failed`, as does a module
/// whose CIL does not decode. A failed read names what it read, a store
/// entry by its place in the store, and how the command ended, never the
/// store's path or the command's stderr: both parts of the path are
/// configuration that runs to the end of its line, and the tools' errors
/// name the path (`process-docs/skills/selinux-policy-store.md`). The CIL
/// is read as base64 and decompressed here, so the base needs no tool
/// beyond coreutils and a shell.
fn read_base_selinux(
    exec_in_container: &dyn Fn(&[&str]) -> ExecResult,
    exec_failed: &dyn Fn(String) -> ExtractionError,
) -> Result<(BaseSelinux, Vec<Warning>), ExtractionError> {
    // `what` is the operation and its object, as the error states them.
    let run = |command: &[&str], what: String| {
        let result = exec_in_container(command);
        if result.success() {
            Ok(result.stdout)
        } else {
            Err(exec_failed(format!(
                "could not {what} ({})",
                exec_outcome(&result)
            )))
        }
    };
    let read = |path: &str, what: String| {
        run(
            &["sh", "-c", READ_IF_PRESENT, "sh", path],
            format!("read {what}"),
        )
    };
    let store_entry = |entry: &str| format!("{entry} in {BASE_STORE_LABEL}");
    let mut warnings = Vec::new();

    // An absent or incomplete config is `None` in the field it would fill;
    // the render says so, so its warnings are not repeated here.
    let (config, _) =
        parse_selinux_config(&read(SELINUX_CONFIG_PATH, SELINUX_CONFIG_PATH.to_string())?);
    let root = store_root_from_conf(&read(SEMANAGE_CONF, SEMANAGE_CONF.to_string())?)
        .unwrap_or_else(|| DEFAULT_STORE_ROOT.to_string());
    let policy_type = config.policy_type.as_deref().unwrap_or(DEFAULT_POLICY_TYPE);
    let store = format!("{}/{policy_type}/active", root.trim_end_matches('/'));
    let in_store = |file: &str| format!("{store}/{file}");
    let read_store = |file: &str| read(&in_store(file), store_entry(file));

    let booleans_text = read_store(BOOLEANS_LOCAL)?;
    let local_text = read_store("file_contexts.local")?;
    let subs_text = read_store("file_contexts.subs")?;
    // The path holds the configured policy type, so it is named without it.
    let subs_dist_text = read(
        &format!("/etc/selinux/{policy_type}/contexts/files/file_contexts.subs_dist"),
        "the base image's installed file_contexts.subs_dist".to_string(),
    )?;
    let ports_text = read_store(PORTS_LOCAL)?;
    let module_listing = run(
        &["sh", "-c", LIST_MODULES, "sh", &in_store("modules")],
        format!("list {}", store_entry("modules/")),
    )?;
    let kargs_listing = run(
        &["sh", "-c", LIST_KARGS, "sh", KARGS_D],
        format!("list {KARGS_D}"),
    )?;

    let (boolean_list, boolean_faults) = parse_booleans_local(&booleans_text);
    if !boolean_faults.is_empty() {
        warnings.push(baseline_warning(format!(
            "{} lines of the base image's {BOOLEANS_LOCAL} were left out of its recorded \
             SELinux booleans: inspectah cannot read them",
            boolean_faults.len()
        )));
    }
    let booleans = boolean_list
        .into_iter()
        .map(|boolean| (boolean.name, boolean.value))
        .collect();

    let fcontext_rules: Vec<FcontextRule> = local_text
        .lines()
        .filter_map(parse_file_contexts_local_line)
        .chain(subs_text.lines().filter_map(parse_file_contexts_subs_line))
        .collect();

    let mut policy_equivalences = BTreeMap::new();
    let mut unread_equivalences = 0;
    for rule in subs_dist_text
        .lines()
        .filter_map(parse_file_contexts_subs_line)
    {
        match rule {
            FcontextRule::Equivalence {
                subject,
                labeled_like,
                ..
            } => {
                policy_equivalences.insert(subject, labeled_like);
            }
            _ => unread_equivalences += 1,
        }
    }
    if unread_equivalences > 0 {
        warnings.push(baseline_warning(format!(
            "{unread_equivalences} lines of the base image's file_contexts.subs_dist were left \
             out of its recorded equivalences: inspectah cannot read them"
        )));
    }

    let (port_list, port_faults) = parse_ports_local(&ports_text);
    if !port_faults.is_empty() {
        warnings.push(baseline_warning(format!(
            "{} lines of the base image's {PORTS_LOCAL} were left out of its recorded port \
             labels: inspectah cannot read them",
            port_faults.len()
        )));
    }
    let port_labels: BTreeSet<PortLabelKey> = port_list
        .into_iter()
        .map(|label| PortLabelKey {
            protocol: label.protocol,
            port: label.port,
            label_type: label.label_type,
        })
        .collect();

    let (entries, disabled, refused_modules) = parse_module_listing(&module_listing);
    if refused_modules > 0 {
        warnings.push(baseline_warning(format!(
            "{refused_modules} entries of the base image's SELinux module store were left out \
             of its recorded modules: inspectah cannot use their names"
        )));
    }
    let mut modules = BTreeMap::new();
    let effect = modules_in_effect(&entries, &disabled);
    for (name, priority) in effect.in_effect {
        if !is_local_priority(priority) {
            continue;
        }
        let dir = priority_dir(priority);
        let cil_entry = format!("modules/{dir}/{name}/cil");
        let encoded = run(
            &["base64", "-w0", &in_store(&cil_entry)],
            format!(
                "read {}",
                store_entry(&format!("modules/{dir}/{}/cil", name.escape_debug()))
            ),
        )?;
        let failed = |why: String| {
            exec_failed(format!(
                "SELinux policy module \"{}\" at priority {priority}: {why}",
                name.escape_debug()
            ))
        };
        let stored = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|_| {
                failed(format!(
                    "its CIL in {BASE_STORE_LABEL} was not read as base64"
                ))
            })?;
        let cil =
            decode_module_cil(stored).map_err(|fault| failed(fault.describe(BASE_STORE_LABEL)))?;
        modules.insert(name, BaseModule::Local(CilDigest::of(&cil)));
    }
    for name in disabled {
        modules.insert(name, BaseModule::Disabled);
    }

    let mut kargs_files: Vec<&str> = kargs_listing.split('\0').collect();
    // What follows the last NUL: empty when the output ends on a whole
    // name, otherwise part of one, which is not opened.
    if !kargs_files.pop().unwrap_or_default().is_empty() {
        warnings.push(baseline_warning(
            "the base image's kargs.d listing ended part way through a file name; that file's \
             kernel arguments were not recorded"
                .to_string(),
        ));
    }
    kargs_files.sort_unstable();
    let mut selinux_kargs = Vec::new();
    for file in kargs_files {
        let text = read(
            &format!("{KARGS_D}/{file}"),
            format!("{KARGS_D}/{}", file.escape_debug()),
        )?;
        let Ok(parsed) = toml::from_str::<KargsFile>(&text) else {
            warnings.push(baseline_warning(format!(
                "the base image's kargs.d file \"{}\" is not TOML inspectah can read; its \
                 kernel arguments were not recorded",
                file.escape_debug()
            )));
            continue;
        };
        for karg in &parsed.kargs {
            selinux_kargs.extend(
                kernel_args(karg)
                    .into_iter()
                    .filter(|arg| {
                        SELINUX_MODE_KARGS
                            .iter()
                            .any(|k| kernel_name_eq(arg.name(), k))
                    })
                    .map(|arg| arg.raw().to_string()),
            );
        }
    }

    Ok((
        BaseSelinux {
            configured: config.mode,
            policy_type: config.policy_type,
            kernel_args: selinux_kargs,
            booleans,
            fcontext_rules,
            policy_equivalences,
            port_labels,
            modules,
        },
        warnings,
    ))
}

/// The store's `(priority, name)` module copies and the names turned
/// off, from [`LIST_MODULES`] output, with the count of entries left out:
/// a name libsemanage would not accept, one under a directory it would
/// not read as a priority ([`modules_entry`]), or a trailing partial
/// entry. A hidden directory is passed over, as libsemanage passes it
/// over.
fn parse_module_listing(listing: &str) -> (Vec<(u16, String)>, BTreeSet<String>, usize) {
    let mut entries = Vec::new();
    let mut disabled = BTreeSet::new();
    let mut refused = 0;
    let mut records: Vec<&str> = listing.split('\0').collect();
    // What follows the last NUL: empty when the output ends on a whole
    // entry.
    if !records.pop().unwrap_or_default().is_empty() {
        refused += 1;
    }
    for record in records {
        let Some((dir, name)) = record.split_once('/') else {
            continue;
        };
        let priority = match modules_entry(dir) {
            ModulesEntry::Priority(priority) => Some(priority),
            ModulesEntry::Disabled => None,
            ModulesEntry::Hidden => continue,
            ModulesEntry::NotAPriority => {
                refused += 1;
                continue;
            }
        };
        if !is_module_name(name) {
            refused += 1;
            continue;
        }
        match priority {
            Some(priority) => entries.push((priority, name.to_string())),
            None => {
                disabled.insert(name.to_string());
            }
        }
    }
    (entries, disabled, refused)
}

/// A scan warning about the base facts.
fn baseline_warning(message: String) -> Warning {
    Warning {
        inspector: BASELINE_WARNING_SOURCE.into(),
        message,
        ..Default::default()
    }
}

/// Names and ids from `getent passwd` or `getent group` output: field 1
/// and field 3 of each `:`-separated line, the first line for a name
/// listed twice. Returns the accounts and the
/// count of lines left out, a name [`AccountName`] refuses or a line that
/// is not an entry. The names left out are never returned.
fn parse_getent_ids(output: &str) -> (BTreeMap<AccountName, u32>, usize) {
    let mut ids = BTreeMap::new();
    let mut refused = 0;
    for line in output.lines().filter(|l| !l.is_empty()) {
        let mut fields = line.split(':');
        let entry = match (fields.next(), fields.nth(1)) {
            (Some(name), Some(id)) => AccountName::parse(name).ok().zip(id.parse::<u32>().ok()),
            _ => None,
        };
        match entry {
            // `getent` lists an account once per database that holds it
            // (`/etc/group` and the image's `/usr/lib/group`); a lookup
            // by name answers the first, so the first is kept.
            Some((name, id)) => {
                ids.entry(name).or_insert(id);
            }
            None => refused += 1,
        }
    }
    (ids, refused)
}

/// The fields of each `getent` line whose name [`parse_getent_ids`]
/// keeps, the first line for a name listed twice, as that function keeps
/// the first id.
fn getent_fields(output: &str) -> BTreeMap<AccountName, Vec<&str>> {
    let mut entries = BTreeMap::new();
    for line in output.lines().filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split(':').collect();
        let id_parses = fields.get(2).is_some_and(|id| id.parse::<u32>().is_ok());
        if let Some(name) = fields.first().and_then(|n| AccountName::parse(n).ok())
            && id_parses
        {
            entries.entry(name).or_insert(fields);
        }
    }
    entries
}

/// The shell and home of each user in `getent passwd` output: fields 7
/// and 6. A line short of seven fields gives empty values.
fn parse_getent_logins(output: &str) -> BTreeMap<AccountName, BaseLogin> {
    getent_fields(output)
        .into_iter()
        .map(|(name, fields)| {
            let field = |i: usize| fields.get(i).copied().unwrap_or_default().to_string();
            (
                name,
                BaseLogin {
                    shell: field(6),
                    home: field(5),
                },
            )
        })
        .collect()
}

/// The members each group in `getent group` output lists: field 4,
/// split on commas.
fn parse_getent_members(output: &str) -> BTreeMap<AccountName, Vec<String>> {
    getent_fields(output)
        .into_iter()
        .map(|(name, fields)| {
            let members = fields
                .get(3)
                .map(|list| {
                    list.split(',')
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (name, members)
        })
        .collect()
}

/// Base paths from [`PATH_RECORD_FORMAT`] output. A `d` record is a
/// directory and an `l` record a link to one: under `/etc`, `/opt` and
/// `/usr/local` `find -xtype d` kept only those, and every link directly
/// under `/` leads to a directory once the system boots. Returns the
/// paths and the count of records left out: a path [`Destination`]
/// refuses (such as one holding a newline), a record that does not parse,
/// or a trailing partial record. A record left out never touches another
/// entry.
fn parse_path_rows(outputs: &[&str]) -> (BTreeMap<Destination, BasePath>, usize) {
    let mut paths = BTreeMap::new();
    let mut refused = 0;
    for output in outputs {
        let mut fields: Vec<&str> = output.split('\0').collect();
        // What follows the last NUL: empty when the output ends on a
        // complete record, otherwise the start of a partial one.
        let tail = fields.pop().unwrap_or_default();
        let (records, partial) = fields.as_chunks::<PATH_RECORD_FIELDS>();
        if !partial.is_empty() || !tail.is_empty() {
            refused += 1;
        }
        for record in records {
            match parse_path_record(record) {
                Some((path, base_path)) => {
                    paths.insert(path, base_path);
                }
                None => refused += 1,
            }
        }
    }
    (paths, refused)
}

/// One [`PATH_RECORD_FORMAT`] record's fields, or `None` when they do not
/// parse.
fn parse_path_record(
    [kind, mode, uid, gid, target, path]: &[&str; PATH_RECORD_FIELDS],
) -> Option<(Destination, BasePath)> {
    let base_path = match *kind {
        "d" => BasePath::Directory {
            mode: Mode::new(u16::from_str_radix(mode, 8).ok()?).ok()?,
            uid: uid.parse().ok()?,
            gid: gid.parse().ok()?,
        },
        "l" => BasePath::DirectoryLink {
            target: (*target).to_string(),
        },
        _ => return None,
    };
    Some((Destination::new(path).ok()?, base_path))
}

/// `install_weak_deps` from `dnf.conf`'s `[main]` section, read as dnf 4
/// reads a boolean (`1`, `yes`, `true`, `on` or their opposites, any
/// case); [`DNF_WEAK_DEPS_DEFAULT`] when the key is absent or its value is
/// none of those.
fn parse_install_weak_deps(dnf_conf: &str) -> bool {
    let mut in_main = false;
    let mut value = DNF_WEAK_DEPS_DEFAULT;
    for line in dnf_conf.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main = line == "[main]";
            continue;
        }
        if !in_main || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "install_weak_deps" {
            continue;
        }
        match val.trim().to_ascii_lowercase().as_str() {
            "1" | "yes" | "true" | "on" => value = true,
            "0" | "no" | "false" | "off" => value = false,
            _ => {}
        }
    }
    value
}

/// How a failed command ended, for an error that leaves its stderr out:
/// timed out, or its exit status.
fn exec_outcome(result: &ExecResult) -> String {
    if result.timed_out() {
        "timed out".to_string()
    } else {
        format!("exit status {}", result.exit_code)
    }
}

/// Build the error for a failed container step: how the command ended,
/// never its stderr, which can name host paths or registry credentials.
fn container_failed(
    step: ContainerStep,
    image_ref: &str,
    image_source: ImageSource,
    result: &ExecResult,
) -> ExtractionError {
    ExtractionError::ContainerFailed {
        step,
        image_ref: image_ref.to_string(),
        image_source,
        reason: exec_outcome(result),
    }
}

/// Run a command through the nsenter prefix.
fn run_nsenter(executor: &dyn Executor, cmd_and_args: &[&str]) -> ExecResult {
    let mut full_args: Vec<&str> = NSENTER_PREFIX.to_vec();
    full_args.extend_from_slice(cmd_and_args);
    executor.run(full_args[0], &full_args[1..])
}

/// Run a command through the nsenter prefix with stderr passed through
/// to the terminal for live progress output.
#[allow(dead_code)] // retained for future callers
fn run_nsenter_passthrough(executor: &dyn Executor, cmd_and_args: &[&str]) -> ExecResult {
    let mut full_args: Vec<&str> = NSENTER_PREFIX.to_vec();
    full_args.extend_from_slice(cmd_and_args);
    executor.run_passthrough_stderr(full_args[0], &full_args[1..])
}

/// Run a command through the nsenter prefix with per-line stderr callback.
fn run_nsenter_with_callback(
    executor: &dyn Executor,
    cmd_and_args: &[&str],
    on_line: &mut dyn FnMut(&str),
) -> ExecResult {
    let mut full_args: Vec<&str> = NSENTER_PREFIX.to_vec();
    full_args.extend_from_slice(cmd_and_args);
    executor.run_with_line_callback(full_args[0], &full_args[1..], on_line)
}

/// Capture the image digest. Primary: `podman inspect --format '{{.Digest}}'`.
/// Fallback: `podman inspect --format '{{index .RepoDigests 0}}'` and extract
/// the digest after `@`.
fn capture_image_digest(
    executor: &dyn Executor,
    image_ref: &str,
) -> Result<String, ExtractionError> {
    // Primary attempt.
    let primary = run_nsenter(
        executor,
        &["podman", "inspect", "--format", "{{.Digest}}", image_ref],
    );
    if primary.success() {
        let digest = primary.stdout.trim().to_string();
        if !digest.is_empty() {
            return Ok(digest);
        }
    }

    // Fallback: RepoDigests[0].
    let fallback = run_nsenter(
        executor,
        &[
            "podman",
            "inspect",
            "--format",
            "{{index .RepoDigests 0}}",
            image_ref,
        ],
    );
    if fallback.success() {
        let raw = fallback.stdout.trim();
        if let Some(pos) = raw.rfind('@') {
            let digest = raw[pos + 1..].to_string();
            if !digest.is_empty() {
                return Ok(digest);
            }
        }
    }

    Err(ExtractionError::DigestFailed(format!(
        "no digest found for {image_ref}"
    )))
}

/// Parse NEVRA tab-separated output into a package map keyed by `name.arch`.
fn parse_nevra_output(output: &str) -> HashMap<String, BaselinePackageEntry> {
    let mut packages = HashMap::new();

    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 5 {
            continue;
        }

        let name = parts[0].to_string();
        let epoch_raw = parts[1].trim();
        let epoch = if epoch_raw == "(none)" || epoch_raw.is_empty() {
            None
        } else {
            Some(epoch_raw.to_string()) // keeps "0" as Some("0")
        };
        let version = parts[2].to_string();
        let release = parts[3].to_string();
        let arch = parts[4].to_string();

        let key = format!("{}.{}", name, arch);
        packages.insert(
            key,
            BaselinePackageEntry {
                name,
                epoch,
                version,
                release,
                arch,
            },
        );
    }

    packages
}

/// Returns current UTC time as ISO-8601 string.
///
/// Uses a simple approach without requiring the `chrono` crate.
fn chrono_now_utc() -> String {
    // Use SystemTime for a simple UTC timestamp.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();

    // Convert to rough ISO-8601 (good enough for extraction metadata).
    let days = secs / 86400;
    let remaining = secs % 86400;
    let hours = remaining / 3600;
    let minutes = (remaining % 3600) / 60;
    let seconds = remaining % 60;

    // Calculate year/month/day from days since epoch.
    let (year, month, day) = days_to_ymd(days);

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hours, minutes, seconds
    )
}

/// Convert days since Unix epoch to (year, month, day).
fn days_to_ymd(days_since_epoch: u64) -> (u64, u64, u64) {
    // Algorithm adapted from Howard Hinnant's civil_from_days.
    let z = days_since_epoch as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as u64, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// libsemanage reads only `001` to `999` as priorities, named as it
    /// writes them; any other entry of the base's `modules/` is left out,
    /// counted, never read as a module. A hidden entry is passed over, as
    /// libsemanage's listing passes it over.
    #[test]
    fn base_module_listing_reads_only_priorities_libsemanage_reads() {
        let listing: String = [
            "100/base",
            "400/myapp",
            "999/top",
            "disabled/off",
            ".cache/x",
            "000/ghost",
            "1000/big",
            "50/short",
            "0400/wide",
            "tmp/odd",
        ]
        .iter()
        .map(|entry| format!("{entry}\0"))
        .collect();
        let (entries, disabled, refused) = parse_module_listing(&listing);
        assert_eq!(
            entries,
            [
                (100, "base".to_string()),
                (400, "myapp".to_string()),
                (999, "top".to_string())
            ]
        );
        assert_eq!(disabled, BTreeSet::from(["off".to_string()]));
        assert_eq!(refused, 5);
    }

    #[test]
    fn test_parse_nevra_basic() {
        let output = "bash\t0\t5.2.26\t3.el9\tx86_64\ncoreutils\t0\t9.1\t13.el9\tx86_64\n";
        let pkgs = parse_nevra_output(output);
        assert_eq!(pkgs.len(), 2);
        assert!(pkgs.contains_key("bash.x86_64"));
        assert!(pkgs.contains_key("coreutils.x86_64"));
        // epoch "0" kept as Some("0") to match host RPM parser convention
        assert_eq!(pkgs["bash.x86_64"].epoch, Some("0".to_string()));
    }

    #[test]
    fn test_parse_nevra_with_epoch() {
        let output = "vim\t2\t9.0\t1.el9\tx86_64\n";
        let pkgs = parse_nevra_output(output);
        assert_eq!(pkgs["vim.x86_64"].epoch, Some("2".to_string()));
    }

    #[test]
    fn test_parse_nevra_mixed_arch() {
        let output = "bash\t0\t5.2.26\t3.el9\taarch64\n";
        let pkgs = parse_nevra_output(output);
        assert!(pkgs.contains_key("bash.aarch64"));
        assert!(!pkgs.contains_key("bash.x86_64"));
    }

    #[test]
    fn test_chrono_now_utc_format() {
        let ts = chrono_now_utc();
        // Should match ISO-8601 pattern.
        assert!(ts.ends_with('Z'));
        assert_eq!(ts.len(), 20); // YYYY-MM-DDTHH:MM:SSZ
    }
}
