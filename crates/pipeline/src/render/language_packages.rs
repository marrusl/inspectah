//! Language package Containerfile rendering — pip/npm/gem sections.
//!
//! Replaces advisory stubs with executable COPY/RUN instructions for
//! language environment items. High-confidence items render as active
//! instructions; medium-confidence renders commented-out.

use std::ops::Range;
use std::path::Path;

use inspectah_core::redaction::{
    ScrubOutcome, URL_USERINFO_PLACEHOLDER, UnscrubbedLine, ValueSyntax, value_span_after_key,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderError;
use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem};
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::util::{
    METHOD_GEM_LOCKFILE, METHOD_GEM_SYSTEM, METHOD_NPM_GLOBAL, METHOD_NPM_LOCKFILE,
    METHOD_NPM_MANIFEST, METHOD_PIP_DIST_INFO, METHOD_PYTHON_VENV, env_hash,
};

use crate::archive::is_single_normal_component;
use crate::redaction::patterns::SCHEME_SEPARATOR_RE;

use super::comment::{LINE_TERMINATORS, escape_comment_text};
use super::safety::shell_word;

const HIGH_CONFIDENCE: &str = "high";
const MEDIUM_CONFIDENCE: &str = "medium";

/// What joins a package name to its version: `pip install name==1.0`,
/// `gem install name:1.0`.
const PIP_VERSION_SEPARATOR: &str = "==";
const GEM_VERSION_SEPARATOR: &str = ":";
/// The venv tooling every new venv brings with it: `python3 -m venv` seeds
/// pip on every Python, so pinning the host's would downgrade it. Only pip
/// qualifies. setuptools is seeded only before Python 3.12 and wheel never
/// by `venv`, so an app on RHEL 10 that uses either would lose it; they stay
/// pinned like any other package.
const VENV_SEED_PACKAGES: [&str; 1] = ["pip"];

/// In a bootc image `/root` is `/var/roothome`, so a download cache a build
/// step leaves in root's home ships as image `/var` content, which bootc
/// applies only at install. Every pip command takes this flag, and every npm
/// command points its cache (which also holds its logs and update-notifier
/// file) at [`NPM_BUILD_CACHE`] and removes it in the same `RUN`.
const PIP_NO_CACHE: &str = "--no-cache-dir";
const NPM_BUILD_CACHE: &str = "/tmp/npm-cache";

/// On Node 22 (RHEL 10) an npm step leaves Node's module compile cache,
/// whose default directory is `node-compile-cache` under the temp directory,
/// `/tmp` in a build. Left there it ships in the image's `/tmp`, which
/// `bootc container lint` flags under `nonempty-run-tmp`, so every npm
/// command removes it in the same `RUN` as [`NPM_BUILD_CACHE`].
const NODE_COMPILE_CACHE: &str = "/tmp/node-compile-cache";

/// Runtime RPM package names checked for each ecosystem.
const RUNTIME_PYTHON: &str = "python3";
const RUNTIME_NODEJS: &str = "nodejs";
const RUNTIME_RUBYGEMS: &str = "rubygems";

/// Returns true if the item is a pip environment (venv or system-level).
pub fn is_pip_env(item: &NonRpmItem) -> bool {
    item.method == METHOD_PYTHON_VENV || item.method == METHOD_PIP_DIST_INFO
}

/// Returns true if the item is an npm environment (lockfile or manifest-only).
fn is_npm_env(item: &NonRpmItem) -> bool {
    item.method == METHOD_NPM_LOCKFILE || item.method == METHOD_NPM_MANIFEST
}

/// Returns true if the item is an npm global environment.
fn is_npm_global_env(item: &NonRpmItem) -> bool {
    item.method == METHOD_NPM_GLOBAL
}

/// Returns true if the item is a gem environment (lockfile or system).
fn is_gem_env(item: &NonRpmItem) -> bool {
    item.method == METHOD_GEM_LOCKFILE || item.method == METHOD_GEM_SYSTEM
}

/// Returns true if the item is a language environment handled by this module.
pub fn is_language_env(item: &NonRpmItem) -> bool {
    language_ecosystem(item).is_some()
}

/// The ecosystem of a language environment this module renders, or `None`
/// for any other non-RPM item (a bare binary, a git checkout).
///
/// Derived from `method`, never from `lang`: the collector leaves `lang`
/// empty on venvs and lockfile projects and sets it on ELF binaries. This
/// is the identity refine keys a language environment row by, so the view
/// lists exactly what this module renders and an operator's include
/// reaches the same item.
pub fn language_ecosystem(item: &NonRpmItem) -> Option<&'static str> {
    if is_pip_env(item) {
        Some("pip")
    } else if is_npm_env(item) || is_npm_global_env(item) {
        Some("npm")
    } else if is_gem_env(item) {
        Some("gem")
    } else {
        None
    }
}

/// Render Containerfile lines for all language package environments.
///
/// Processes ALL language environment items regardless of `include` state.
/// Medium-confidence excluded items render as commented-out blocks so they
/// remain visible and reviewable in the Containerfile.
pub fn language_package_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let nrs = match &snap.non_rpm_software {
        Some(n) if !n.items.is_empty() => n,
        _ => return Vec::new(),
    };

    // Collect RPM package names for runtime prerequisite checks.
    let rpm_names = collect_rpm_names(snap);

    let pip_items: Vec<&NonRpmItem> = nrs.items.iter().filter(|i| is_pip_env(i)).collect();
    let npm_items: Vec<&NonRpmItem> = nrs.items.iter().filter(|i| is_npm_env(i)).collect();
    let npm_global_items: Vec<&NonRpmItem> =
        nrs.items.iter().filter(|i| is_npm_global_env(i)).collect();
    let gem_items: Vec<&NonRpmItem> = nrs.items.iter().filter(|i| is_gem_env(i)).collect();

    if pip_items.is_empty()
        && npm_items.is_empty()
        && npm_global_items.is_empty()
        && gem_items.is_empty()
    {
        return Vec::new();
    }

    let mut lines = Vec::new();

    if !pip_items.is_empty() {
        lines.extend(render_pip_section(&pip_items, &rpm_names));
    }
    if !npm_items.is_empty() {
        lines.extend(render_npm_section(&npm_items, &rpm_names));
    }
    if !npm_global_items.is_empty() {
        lines.extend(render_npm_global_section(&npm_global_items, &rpm_names));
    }
    if !gem_items.is_empty() {
        lines.extend(render_gem_section(&gem_items, &rpm_names));
    }

    lines
}

/// Collect RPM package names the image has: the host's added packages and
/// the base image's own.
///
/// A runtime the base image ships is never an added package, so checking
/// `packages_added` alone reports it missing above steps that use it.
/// Both lists hold bare `%{NAME}` values (the arch is its own field), so
/// a name is taken whole: `python3.11` is a different package from
/// `python3`.
fn collect_rpm_names(snap: &InspectionSnapshot) -> Vec<String> {
    let rpm = match &snap.rpm {
        Some(r) => r,
        None => return Vec::new(),
    };
    rpm.packages_added
        .iter()
        .map(|p| p.name.clone())
        .chain(snap.baseline.package_names().into_iter().map(str::to_owned))
        .collect()
}

/// Check if a runtime package is present in the RPM list.
fn has_runtime(rpm_names: &[String], runtime: &str) -> bool {
    rpm_names.iter().any(|n| n == runtime)
}

/// The comment above a language section whose runtime package the image
/// does not have.
fn missing_runtime_warning(runtime: &str) -> String {
    format!("# WARNING: {runtime} not found in RPM package list. Add it before this section.")
}

/// Format a pinned package list, each name joined to its version by
/// `separator`: `pkg1==ver1 pkg2==ver2` for pip (`==`), `gem1:ver1` for
/// `gem install` (`:`).
///
/// The result only ever lands in commented-out `RUN` lines, so it is
/// sanitized for a comment context rather than rejected: a newline in a
/// package name would otherwise close the comment and turn the rest of
/// the name into an active instruction. pip names come from `.dist-info`
/// directory names, which an app-owned venv's service account can write.
fn pinned_package_list<'a>(
    packages: impl IntoIterator<Item = &'a LanguagePackage>,
    separator: &str,
) -> String {
    let joined = packages
        .into_iter()
        .map(|p| {
            if p.version.is_empty() {
                p.name.clone()
            } else {
                format!("{}{separator}{}", p.name, p.version)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    sanitize_for_comment(&joined)
}

/// Returns true if a token is unsafe to interpolate into a rendered `RUN`
/// line. Every shell interpolation in this module goes through
/// [`shell_word`] (paths, the venv name, and each npm-global token), which
/// leaves a word bare only when every byte is one the shell reads as
/// itself and single-quotes it otherwise, so only what breaks out of the
/// line is refused: every character in [`LINE_TERMINATORS`], and the
/// quote, which `shell_word` could escape but which the sites refused
/// before it existed. The newline ends a Containerfile instruction; the
/// others are line breaks to a terminal or editor, and what the build
/// parser makes of them is unverified. Do not interpolate a checked value
/// anywhere except through `shell_word`: this check is safe only because
/// every site does.
fn contains_unsafe_chars(s: &str) -> bool {
    s.contains('\'') || s.contains(LINE_TERMINATORS)
}

/// Returns true if `version` is a plain RubyGems version, one
/// `gem install name:version` passes as a single argument: a digit, then
/// only ASCII letters, digits, `.` and `-` (`2.4.19`, `1.0.0.pre1`,
/// `1.0.0-rc1`).
fn is_plain_gem_version(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// Sanitize a value for display in Containerfile comments.
///
/// Doubles single quotes, then applies [`escape_comment_text`].
pub(super) fn sanitize_for_comment(s: &str) -> String {
    escape_comment_text(&s.replace('\'', "''"))
}

/// Restore the leading `/` on a path the collector stored relative.
///
/// Leading-slash normalization is `trim_start_matches('/')` on both halves
/// of this contract: the collectors in `nonrpm.rs` strip *every* leading
/// slash before storing, and the renderers strip again before prepending
/// exactly one. `strip_prefix('/')` removes only the first, so mixing the
/// two turns a doubled root into `//opt` on one side and `/opt` on the
/// other for the same stored path.
fn absolute_path(stored_path: &str) -> String {
    format!("/{}", stored_path.trim_start_matches('/'))
}

// ---------------------------------------------------------------------------
// pip rendering
// ---------------------------------------------------------------------------

fn render_pip_section(items: &[&NonRpmItem], rpm_names: &[String]) -> Vec<String> {
    let mut lines = Vec::new();

    if !has_runtime(rpm_names, RUNTIME_PYTHON) && !rpm_names.is_empty() {
        lines.push(missing_runtime_warning(RUNTIME_PYTHON));
    }

    for item in items {
        lines.push(String::new());
        lines.extend(render_pip_item(item));
    }

    lines
}

fn render_pip_item(item: &NonRpmItem) -> Vec<String> {
    let mut lines = Vec::new();

    // Low confidence: advisory only (defensive — should not occur after hardening).
    if item.confidence != HIGH_CONFIDENCE && item.confidence != MEDIUM_CONFIDENCE {
        lines.push(format!(
            "# pip packages: {} (low confidence, review required)",
            item.path
        ));
        return lines;
    }

    // Excluded items never render as active, even at high confidence.
    // Downgrade to medium so they render commented-out.
    let effective_confidence = if !item.disposition.is_included() {
        MEDIUM_CONFIDENCE
    } else {
        item.confidence.as_str()
    };

    let is_venv = item.method == METHOD_PYTHON_VENV;
    let has_requirements = item.manifest_files.contains_key("requirements.txt");

    // C-extension safety gate.
    if item.has_c_extensions {
        lines.push(
            "# WARNING: This environment contains packages with C extensions that may need".into(),
        );
        lines.push("# native compilation toolchains (gcc, python3-devel).".into());
    }

    let abs_path = absolute_path(&item.path);

    // Shell injection safety: reject paths with unsafe characters.
    if contains_unsafe_chars(&abs_path) {
        lines.push(format!(
            "# WARNING: path contains unsafe characters, skipping: {}",
            sanitize_for_comment(&abs_path)
        ));
        return lines;
    }

    if is_venv && has_requirements && effective_confidence == HIGH_CONFIDENCE {
        // High confidence venv with requirements.txt: executable COPY/RUN.
        let hash = env_hash(&item.path);
        // The directory name is interpolated into `/tmp/<name>-requirements.txt`,
        // which is a separate token from the venv path and gets no quoting
        // from it. Every site below passes it through `shell_word`: unquoted,
        // a plain space in the name gives `COPY` three arguments, and any
        // shell metacharacter reaching the `RUN` lines would execute.
        // Quoting what needs it is also what makes the narrow path predicate
        // safe while `contains_unsafe_chars` admits metacharacters.
        let venv_name = std::path::Path::new(&abs_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "venv".to_string());
        let fidelity = if item.rpm_filtered {
            "from requirements.txt, RPM-filtered"
        } else {
            "from requirements.txt"
        };

        let requirements = shell_word(&format!("/tmp/{venv_name}-requirements.txt"));
        let venv = shell_word(&abs_path);
        lines.push(format!("# pip packages: {abs_path} ({fidelity})"));
        lines.push(format!(
            "COPY language-packages/pip/{hash}/requirements.txt {requirements}"
        ));
        let venv_flags = if item.system_site_packages {
            "--system-site-packages "
        } else {
            ""
        };
        lines.push(format!("RUN python3 -m venv {venv_flags}{venv} \\"));
        lines.push(format!(
            "    && {venv}/bin/pip install {PIP_NO_CACHE} -r {requirements} \\"
        ));
        lines.push(format!("    && rm {requirements}"));
    } else if is_venv {
        // Medium confidence venv (no requirements.txt): commented out.
        // The venv's pip is left out: the new venv seeds its own.
        let pkgs = pinned_package_list(
            item.packages.iter().filter(|p| {
                !VENV_SEED_PACKAGES
                    .iter()
                    .any(|seed| p.name.eq_ignore_ascii_case(seed))
            }),
            PIP_VERSION_SEPARATOR,
        );
        lines.push(format!(
            "# pip packages: {abs_path} (detected via dist-info, \
             transitive deps may differ)"
        ));
        lines.push("# Uncomment after verifying package list is complete:".into());
        let venv_flags = if item.system_site_packages {
            "--system-site-packages "
        } else {
            ""
        };
        let venv = shell_word(&abs_path);
        lines.push(format!("# RUN python3 -m venv {venv_flags}{venv} \\"));
        if pkgs.is_empty() {
            lines.push(format!(
                "#     && {venv}/bin/pip install {PIP_NO_CACHE} <packages>"
            ));
        } else {
            lines.push(format!(
                "#     && {venv}/bin/pip install {PIP_NO_CACHE} {pkgs}"
            ));
        }
    } else {
        // System-level pip (always medium confidence): commented out.
        let pkgs = pinned_package_list(&item.packages, PIP_VERSION_SEPARATOR);
        let fidelity = if item.rpm_filtered {
            "detected via pip list, RPM-filtered"
        } else {
            "detected via pip list"
        };
        lines.push(format!("# pip packages: system ({fidelity})"));
        lines.push("# Uncomment after verifying package list is complete:".into());
        if pkgs.is_empty() {
            lines.push(format!("# RUN pip install {PIP_NO_CACHE} <packages>"));
        } else {
            lines.push(format!("# RUN pip install {PIP_NO_CACHE} {pkgs}"));
        }
    }

    lines
}

// ---------------------------------------------------------------------------
// npm rendering
// ---------------------------------------------------------------------------

fn render_npm_section(items: &[&NonRpmItem], rpm_names: &[String]) -> Vec<String> {
    let mut lines = Vec::new();

    if !has_runtime(rpm_names, RUNTIME_NODEJS) && !rpm_names.is_empty() {
        lines.push(missing_runtime_warning(RUNTIME_NODEJS));
    }

    for item in items {
        lines.push(String::new());
        lines.extend(render_npm_item(item));
    }

    lines
}

/// The two files `npm ci` needs. The active npm block copies both.
const NPM_MANIFESTS: [&str; 2] = ["package.json", "package-lock.json"];

/// Whether an npm project renders its active install, which is also when
/// its manifests are staged: included, high confidence, and holding both
/// manifests.
///
/// The last condition is checked here rather than left to the collector,
/// which now marks a project high only when it read both files. A snapshot
/// the previous binary wrote can hold a high-confidence item with the
/// lockfile alone, and nothing about its schema version says so; its
/// active `COPY` of `package.json` would name a file no export writes.
fn npm_item_is_active(item: &NonRpmItem) -> bool {
    item.disposition.is_included()
        && item.confidence == HIGH_CONFIDENCE
        && NPM_MANIFESTS
            .iter()
            .all(|name| item.manifest_files.contains_key(*name))
}

fn render_npm_item(item: &NonRpmItem) -> Vec<String> {
    let mut lines = Vec::new();

    // Low confidence: advisory only (defensive — should not occur after hardening).
    if item.confidence != HIGH_CONFIDENCE && item.confidence != MEDIUM_CONFIDENCE {
        let project_path = absolute_path(&item.path);
        lines.push(format!(
            "# npm packages: {project_path} (low confidence, review required)"
        ));
        return lines;
    }

    let hash = env_hash(&item.path);
    let project_path = absolute_path(&item.path);

    // Shell injection safety: reject paths with unsafe characters.
    if contains_unsafe_chars(&project_path) {
        lines.push(format!(
            "# WARNING: path contains unsafe characters, skipping: {}",
            sanitize_for_comment(&project_path)
        ));
        return lines;
    }

    // An excluded item never renders as active, even at high confidence,
    // and an active one holds both manifests, so both `COPY` lines below
    // have a staged source and `npm ci` has the pair it requires.
    if npm_item_is_active(item) {
        lines.push(format!(
            "# npm packages: {project_path} (from package-lock.json)"
        ));
        lines.push(format!(
            "COPY language-packages/npm/{hash}/package.json {}/package.json",
            shell_word(&project_path)
        ));
        lines.push(format!(
            "COPY language-packages/npm/{hash}/package-lock.json {}/package-lock.json",
            shell_word(&project_path)
        ));
        lines.push(format!(
            "RUN cd {} && npm ci --production --cache {NPM_BUILD_CACHE} && rm -rf {NPM_BUILD_CACHE} {NODE_COMPILE_CACHE}",
            shell_word(&project_path)
        ));
    } else {
        // Below high, or excluded: advice only. No export stages these
        // manifests, so the block names no `COPY` an operator could
        // uncomment into a build failure; it says what is missing instead.
        lines.push(format!(
            "# npm packages: {project_path} (detected via package-lock.json)"
        ));
        let missing: Vec<&str> = NPM_MANIFESTS
            .iter()
            .copied()
            .filter(|name| !item.manifest_files.contains_key(*name))
            .collect();
        if !missing.is_empty() {
            lines.push(format!(
                "# Not captured from the source host: {}",
                missing.join(", ")
            ));
        }
        lines.push(
            "# The export does not carry this project's manifests. Put package.json and".into(),
        );
        lines.push(format!(
            "# package-lock.json in '{project_path}' in the image, then uncomment:"
        ));
        lines.push(format!(
            "# RUN cd {} && npm ci --production --cache {NPM_BUILD_CACHE} && rm -rf {NPM_BUILD_CACHE} {NODE_COMPILE_CACHE}",
            shell_word(&project_path)
        ));
    }

    lines
}

// ---------------------------------------------------------------------------
// npm global rendering
// ---------------------------------------------------------------------------

fn render_npm_global_section(items: &[&NonRpmItem], rpm_names: &[String]) -> Vec<String> {
    let mut lines = Vec::new();

    if !has_runtime(rpm_names, RUNTIME_NODEJS) && !rpm_names.is_empty() {
        lines.push(missing_runtime_warning(RUNTIME_NODEJS));
    }

    for item in items {
        lines.push(String::new());
        lines.extend(render_npm_global_item(item));
    }

    lines
}

fn render_npm_global_item(item: &NonRpmItem) -> Vec<String> {
    let mut lines = Vec::new();
    // The prefix is never part of a command, only of the comment that
    // labels the section — so it is sanitized rather than rejected. Left
    // raw, a newline in it closes the comment and emits an active `RUN`.
    let prefix = sanitize_for_comment(&absolute_path(&item.path));

    let effective_confidence = if !item.disposition.is_included() {
        MEDIUM_CONFIDENCE
    } else {
        item.confidence.as_str()
    };

    let method_label = if item.confidence == HIGH_CONFIDENCE {
        "detected via npm list -g"
    } else {
        "detected via directory walk"
    };

    // Build package list respecting pin state
    let pkg_list: Vec<String> = item
        .packages
        .iter()
        .filter_map(|p| {
            // Shell injection safety: each token goes through `shell_word`
            // on the `RUN` line, bare only when every byte is one the shell
            // reads as itself, so only a token that breaks the line is
            // refused.
            if contains_unsafe_chars(&p.name) || contains_unsafe_chars(&p.version) {
                None
            } else if p.pinned && !p.version.is_empty() {
                Some(shell_word(&format!("{}@{}", p.name, p.version)))
            } else {
                Some(shell_word(&p.name))
            }
        })
        .collect();

    // Count rejected packages.
    let rejected_count = item.packages.len() - pkg_list.len();
    if rejected_count > 0 {
        lines.push(format!(
            "# WARNING: {rejected_count} package(s) skipped due to unsafe characters in name/version"
        ));
    }

    // Quoting stops the shell, not npm: a token such as `--prefix=/x`
    // would still parse as an npm option. The `--` in front of the list
    // ends option parsing, so every token is a package spec.
    let pkg_list = pkg_list.join(" ");

    if effective_confidence == HIGH_CONFIDENCE {
        lines.push(format!("# npm global packages: {prefix} ({method_label})"));
        if item.has_c_extensions {
            lines.push(
                "# WARNING: environment contains native addons, \
                 so build tools (gcc, node-gyp) may be needed"
                    .into(),
            );
        }
        lines.push(format!(
            "RUN npm install -g --cache {NPM_BUILD_CACHE} -- {pkg_list} && rm -rf {NPM_BUILD_CACHE} {NODE_COMPILE_CACHE}"
        ));
    } else {
        lines.push(format!("# npm global packages: {prefix} ({method_label})"));
        lines.push(format!(
            "# RUN npm install -g --cache {NPM_BUILD_CACHE} -- {pkg_list} && rm -rf {NPM_BUILD_CACHE} {NODE_COMPILE_CACHE}"
        ));
    }

    lines
}

// ---------------------------------------------------------------------------
// gem rendering
// ---------------------------------------------------------------------------

fn render_gem_section(items: &[&NonRpmItem], rpm_names: &[String]) -> Vec<String> {
    let mut lines = Vec::new();

    if !has_runtime(rpm_names, RUNTIME_RUBYGEMS) && !rpm_names.is_empty() {
        lines.push(missing_runtime_warning(RUNTIME_RUBYGEMS));
    }

    for item in items {
        lines.push(String::new());
        lines.extend(render_gem_item(item));
    }

    lines
}

fn render_gem_item(item: &NonRpmItem) -> Vec<String> {
    let mut lines = Vec::new();

    // Low confidence: advisory only (defensive — should not occur after hardening).
    if item.confidence != HIGH_CONFIDENCE && item.confidence != MEDIUM_CONFIDENCE {
        let project_path = absolute_path(&item.path);
        lines.push(format!(
            "# gem packages: {project_path} (low confidence, review required)"
        ));
        return lines;
    }

    // System gems come from `gem list`, with no Gemfile or Gemfile.lock
    // collected or staged, so the bundler recipe below would copy files
    // the export does not have. They render a commented `gem install`
    // list instead, as system pip renders `pip install`, and never an
    // active instruction.
    //
    // A version that is not a plain gem version (`default: 2.4.19`, as an
    // older collector stored a default gem's) would split into
    // more than one argument, so that entry is named in an advisory and
    // left out of the install list.
    if item.method == METHOD_GEM_SYSTEM {
        let (installable, refused): (Vec<_>, Vec<_>) = item
            .packages
            .iter()
            .partition(|p| p.version.is_empty() || is_plain_gem_version(&p.version));
        let pkgs = sanitize_for_comment(
            &installable
                .iter()
                .map(|p| {
                    if p.version.is_empty() {
                        p.name.clone()
                    } else {
                        format!("{}{GEM_VERSION_SEPARATOR}{}", p.name, p.version)
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        );
        let fidelity = if item.rpm_filtered {
            "detected via gem list, RPM-filtered"
        } else {
            "detected via gem list"
        };
        lines.push(format!("# gem packages: system ({fidelity})"));
        lines.push("# Uncomment after verifying package list is complete:".into());
        if !pkgs.is_empty() {
            lines.push(format!("# RUN gem install {pkgs}"));
        } else if refused.is_empty() {
            lines.push("# RUN gem install <packages>".into());
        }
        for p in refused {
            lines.push(format!(
                "# Not in the install list, version is not a plain gem version: {} ({})",
                sanitize_for_comment(&p.name),
                sanitize_for_comment(&p.version)
            ));
        }
        return lines;
    }

    // Excluded items never render as active, even at high confidence.
    let effective_confidence = if !item.disposition.is_included() {
        MEDIUM_CONFIDENCE
    } else {
        item.confidence.as_str()
    };

    let hash = env_hash(&item.path);
    let project_path = absolute_path(&item.path);

    // Shell injection safety: reject paths with unsafe characters.
    if contains_unsafe_chars(&project_path) {
        lines.push(format!(
            "# WARNING: path contains unsafe characters, skipping: {}",
            sanitize_for_comment(&project_path)
        ));
        return lines;
    }
    let project = shell_word(&project_path);

    if effective_confidence == HIGH_CONFIDENCE {
        lines.push(format!(
            "# gem packages: {project_path} (from Gemfile.lock)"
        ));
        lines.push(format!(
            "COPY language-packages/gem/{hash}/Gemfile {project}/Gemfile"
        ));
        lines.push(format!(
            "COPY language-packages/gem/{hash}/Gemfile.lock {project}/Gemfile.lock"
        ));
        lines.push(format!(
            "RUN cd {project} && bundle config set --local deployment true && bundle install"
        ));
    } else {
        // Medium confidence: commented out.
        lines.push(format!(
            "# gem packages: {project_path} (detected via Gemfile.lock)"
        ));
        lines.push("# Uncomment after verifying package list is complete:".into());
        lines.push(format!(
            "# COPY language-packages/gem/{hash}/Gemfile {project}/Gemfile"
        ));
        lines.push(format!(
            "# COPY language-packages/gem/{hash}/Gemfile.lock {project}/Gemfile.lock"
        ));
        lines.push(format!(
            "# RUN cd {project} && bundle config set --local deployment true && bundle install"
        ));
    }

    lines
}

// ---------------------------------------------------------------------------
// Manifest staging
//
// The writer lives beside the renderer that emits its COPY lines. Both
// export paths call it, because both export paths render those lines:
// keeping the writer in one of them is what let the CLI scan tarball
// emit `COPY language-packages/...` for a directory it never wrote.
// ---------------------------------------------------------------------------

/// Materialize collected manifest files into the export directory under
/// `language-packages/<ecosystem>/<hash>/`. Only included items with
/// non-empty manifest_files are materialized — excluded items use
/// commented-out inline installs in the Containerfile, not COPY paths.
pub fn write_language_package_manifests(
    snap: &InspectionSnapshot,
    out: &Path,
) -> Result<(), RenderError> {
    let nrs = match &snap.non_rpm_software {
        Some(n) => n,
        None => return Ok(()),
    };

    let redact = is_redaction_active(snap);

    for item in &nrs.items {
        if !item.disposition.is_included() || item.manifest_files.is_empty() {
            continue;
        }

        // Route to ecosystem subdirectory based on the method string —
        // the canonical detection-method key used throughout the pipeline.
        let ecosystem = if item.method == METHOD_PYTHON_VENV || item.method == METHOD_PIP_DIST_INFO
        {
            "pip"
        } else if item.method == METHOD_NPM_LOCKFILE {
            // Stage only what an active `COPY` carries. Otherwise the npm
            // block is commented, so its manifests would ship in the
            // export and never reach the image.
            if !npm_item_is_active(item) {
                continue;
            }
            "npm"
        } else if item.method == METHOD_GEM_LOCKFILE {
            "gem"
        } else {
            continue;
        };

        let hash = env_hash(&item.path);
        let dir = out.join("language-packages").join(ecosystem).join(&hash);
        std::fs::create_dir_all(&dir)
            .map_err(|e| RenderError::Failed(format!("mkdir {}: {e}", dir.display())))?;

        for (filename, content) in &item.manifest_files {
            // The name is a snapshot key joined onto `dir`: an absolute
            // key would replace `dir` and `..` would leave it. Every name
            // the Containerfile copies is a plain file name, so a refused
            // one is never referenced and only this warning records it.
            if !is_single_normal_component(filename) {
                eprintln!(
                    "inspectah: warning: skipping language-package manifest for {}: \
                     {} is not a plain file name",
                    item.path.escape_debug(),
                    filename.escape_debug()
                );
                continue;
            }
            let output = if redact {
                scrub_manifest_auth(filename, content).into_content()
            } else {
                content.clone()
            };
            let file_path = dir.join(filename);
            std::fs::write(&file_path, output)
                .map_err(|e| RenderError::Failed(format!("write {}: {e}", file_path.display())))?;
        }
    }
    Ok(())
}

/// Returns `true` when the snapshot has an active redaction state that
/// warrants scrubbing secrets from exported content.
pub fn is_redaction_active(snap: &InspectionSnapshot) -> bool {
    matches!(
        &snap.redaction_state,
        Some(
            RedactionState::FullyRedacted { .. }
                | RedactionState::PartiallyRedacted { .. }
                | RedactionState::SensitiveRetained { .. }
        )
    )
}

/// Characters that end the authority component of a URL, per RFC 3986:
/// the path, query and fragment delimiters. An `@` after any of these
/// belongs to the path or query, not to the userinfo.
const AUTHORITY_TERMINATORS: [char; 3] = ['/', '?', '#'];

/// Scrub embedded auth credentials from every URL in a string.
/// Replaces `://user:pass@host` with `://REDACTED@host` and
/// `://token@host` with `://REDACTED@host`, for each `://` in `text`: one
/// argument can hold several URLs (`https://u:a@h1/,https://v:b@h2/`),
/// and scrubbing only the first shipped the rest. A JSON-escaped
/// separator (`https:\/\/user@host`) counts as `://`
/// ([`SCHEME_SEPARATOR_RE`]), and its escapes are kept.
///
/// Also returns where each `REDACTED` was written, as byte ranges of the
/// result, including one written over a user information that already
/// read `REDACTED`: the URL pass that runs after this one skips exactly
/// those, which no test of the text could tell apart from the host's own
/// `REDACTED` user name.
pub(crate) fn scrub_url_auth(text: &str) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(text.len());
    let mut written = Vec::new();
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = SCHEME_SEPARATOR_RE.find_at(text, search) {
        let authority_start = found.end();
        let rest = &text[authority_start..];
        // RFC 3986: userinfo runs to the LAST `@` before the authority
        // ends. A password may legitimately contain an `@`, and real
        // clients read it that way (pip masks `deploy:p@s3cret` whole).
        // Taking the first `@` instead left the tail of such a password in
        // the output. Bounding the search by the terminator first is what
        // makes `rfind` safe: an `@` in a query string must not be
        // mistaken for the end of userinfo. A terminator also ends the
        // authority before the next URL's `//`, so spans never overlap.
        let authority_end = rest.find(AUTHORITY_TERMINATORS).unwrap_or(rest.len());
        if let Some(at_pos) = rest[..authority_end].rfind('@') {
            out.push_str(&text[copied..authority_start]);
            written.push(out.len()..out.len() + URL_USERINFO_PLACEHOLDER.len());
            out.push_str(URL_USERINFO_PLACEHOLDER);
            copied = authority_start + at_pos;
        }
        search = authority_start;
    }
    out.push_str(&text[copied..]);
    (out, written)
}

/// What one line's scrubber decided about the line it was given.
enum LineOutcome {
    /// Not a line this scrubber handles. No key matched.
    NotMine,
    /// Handled. The rewritten line, which may be identical, and where in
    /// it [`scrub_url_auth`] wrote its placeholder.
    Rewritten(String, Vec<Range<usize>>),
    /// A key matched and routed this line here, and the value that key
    /// names could not be located. The line is emitted with every URL on
    /// it scrubbed ([`located`]), and the caller has to say so: this is
    /// the state that used to pass in silence under a `FullyRedacted`
    /// label. The ranges are as for `Rewritten`.
    Unlocatable(String, Vec<Range<usize>>, &'static str),
}

/// Run a per-line scrubber over `content`, collecting the lines it was
/// routed to and could not handle.
///
/// Preserves a trailing newline. The previous `lines()` + `join("\n")`
/// dropped one from every manifest it touched, scrubbed or not, which is
/// why the detector in `redact()` cannot compare whole strings.
fn scrub_lines(content: &str, mut scrub: impl FnMut(&str) -> LineOutcome) -> ScrubOutcome {
    let mut out = String::with_capacity(content.len());
    let mut unscrubbed = Vec::new();
    let mut written = Vec::new();
    let mut lines = content.lines().enumerate().peekable();
    while let Some((idx, line)) = lines.next() {
        let at = out.len();
        let (new_line, spans) = match scrub(line) {
            LineOutcome::Rewritten(new_line, spans) => (new_line, spans),
            LineOutcome::NotMine => (line.to_owned(), Vec::new()),
            LineOutcome::Unlocatable(new_line, spans, key) => {
                unscrubbed.push(UnscrubbedLine {
                    line: idx as u32 + 1,
                    key: key.to_string(),
                });
                (new_line, spans)
            }
        };
        out.push_str(&new_line);
        written.extend(spans.into_iter().map(|s| at + s.start..at + s.end));
        if lines.peek().is_some() {
            out.push('\n');
        }
    }
    if content.ends_with('\n') {
        out.push('\n');
    }
    ScrubOutcome {
        content: out,
        unscrubbed,
        written,
    }
}

/// Rebuild `line` with the URLs in each of `spans` (in order, apart)
/// scrubbed, leaving every other byte alone, and say where in the result
/// [`scrub_url_auth`] wrote its placeholder.
///
/// Every scrubber reconstructs through here rather than through
/// `replace`, which rewrote every occurrence of the matched text on the
/// line instead of the one it had located.
fn scrub_spans(line: &str, spans: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(line.len());
    let mut written = Vec::new();
    let mut copied = 0;
    for span in spans {
        out.push_str(&line[copied..span.start]);
        let (scrubbed, at) = scrub_url_auth(&line[span.clone()]);
        let base = out.len();
        written.extend(at.into_iter().map(|w| base + w.start..base + w.end));
        out.push_str(&scrubbed);
        copied = span.end;
    }
    out.push_str(&line[copied..]);
    (out, written)
}

/// What a scrubber that located `spans` on `line`, and could not locate
/// the value of `missed`, returns: nothing routed is [`LineOutcome::NotMine`].
///
/// A missed value is still reported, but its line does not ship as
/// given: every URL on it is scrubbed, located or not
/// ([`scrub_url_auth`] over the whole line). A value whose quote the line
/// never closes (`source "https://u:pw@host/\"`) is not located, and
/// emitting the line unchanged shipped a credential the scrubber had
/// removed before quoted runs read escapes. Taking the user name of
/// another URL on a line nothing could parse is the price.
fn located(
    line: &str,
    routed: bool,
    spans: &[Range<usize>],
    missed: Option<&'static str>,
) -> LineOutcome {
    if !routed {
        return LineOutcome::NotMine;
    }
    let (out, written) = scrub_spans(line, spans);
    match missed {
        // The whole-line scrub rewrites every user information again,
        // the located ones included, so its ranges are all of them.
        Some(key) => {
            let (out, written) = scrub_url_auth(&out);
            LineOutcome::Unlocatable(out, written, key)
        }
        None => LineOutcome::Rewritten(out, written),
    }
}

/// Byte offsets of the starts of `line`'s whitespace-separated tokens.
fn token_starts(line: &str) -> impl Iterator<Item = usize> + '_ {
    line.char_indices()
        .filter(|&(i, c)| {
            !c.is_whitespace()
                && line[..i]
                    .chars()
                    .next_back()
                    .is_none_or(char::is_whitespace)
        })
        .map(|(i, _)| i)
}

/// Scrub auth tokens from manifest file content based on the filename.
///
/// - `requirements.txt`: `--index-url`, `--extra-index-url` and `-i`
/// - `package.json`: `"registry"` URLs with embedded auth
/// - `package-lock.json`: `"resolved"` URLs with embedded auth
/// - `Gemfile`: `source` URLs with embedded auth
/// - `Gemfile.lock`: every `scheme://user:pass@host` URL in raw text
pub fn scrub_manifest_auth(filename: &str, content: &str) -> ScrubOutcome {
    match filename {
        "requirements.txt" => scrub_lines(content, scrub_requirements_line),
        "package.json" => scrub_lines(content, |l| scrub_json_line(l, JSON_REGISTRY_KEY)),
        "package-lock.json" => scrub_lines(content, |l| scrub_json_line(l, JSON_RESOLVED_KEY)),
        "Gemfile" => scrub_lines(content, scrub_gemfile_line),
        "Gemfile.lock" => scrub_lines(content, scrub_gemfile_lock_line),
        _ => ScrubOutcome {
            content: content.to_string(),
            unscrubbed: Vec::new(),
            written: Vec::new(),
        },
    }
}

/// pip index directives, longest first so a prefix match cannot claim a
/// longer directive's argument.
const PIP_INDEX_DIRECTIVES: [&str; 3] = ["--extra-index-url", "--index-url", "-i"];

/// Scrub the URL argument of every pip index directive on a line.
///
/// `--index-url=URL` and `-i URL` are both valid requirements-file
/// syntax, confirmed against pip. The previous `splitn` on whitespace
/// returned `None` for the `=` form and the prefix test never matched
/// the short form, so each passed through untouched. A line can hold
/// several directives (`--index-url A --extra-index-url B`); each is
/// scrubbed, up to a `#` comment, which pip drops. A directive that
/// opens the line routes it, as before; a later token routes only when it
/// is a directive exactly, alone or before `=`.
fn scrub_requirements_line(line: &str) -> LineOutcome {
    let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
    let mut routed = false;
    let mut missed = None;
    for start in token_starts(line) {
        let token = &line[start..];
        if token.starts_with('#') {
            break;
        }
        if spans.last().is_some_and(|s| start < s.end) {
            continue;
        }
        let leading = !routed && line[..start].trim().is_empty();
        let Some(directive) = PIP_INDEX_DIRECTIVES.iter().find(|d| {
            token.starts_with(**d)
                && (leading
                    || token[d.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| c == '=' || c.is_whitespace()))
        }) else {
            continue;
        };
        routed = true;
        match value_span_after_key(line, start + directive.len(), ValueSyntax::OptionArgument) {
            Some(span) => spans.push(span),
            None => missed = missed.or(Some(*directive)),
        }
    }
    located(line, routed, &spans, missed)
}

const JSON_REGISTRY_KEY: &str = "\"registry\"";
const JSON_RESOLVED_KEY: &str = "\"resolved\"";

/// The byte ranges inside the quotes of every JSON string on `line`, in
/// order, read as JSON reads them: a backslash escapes the byte after it,
/// so an escaped quote does not close a string. A string the line leaves
/// open is not one.
fn json_strings(line: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = line.as_bytes();
    let mut strings = Vec::new();
    let mut i = 0;
    while let Some(open) = bytes[i..].iter().position(|&b| b == b'"') {
        let start = i + open + 1;
        let mut j = start;
        let mut close = None;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => j += 2,
                b'"' => {
                    close = Some(j);
                    break;
                }
                _ => j += 1,
            }
        }
        let Some(end) = close else {
            break;
        };
        strings.push(start..end);
        i = end + 1;
    }
    strings
}

/// Scrub the URL value of every JSON member on `line` whose key is
/// `key`.
///
/// The line is read as JSON strings, each value found after its own key's
/// colon, never after the line's first colon or the key's first textual
/// occurrence. A compact `"publishConfig": { "registry": "…" }` put the
/// key-value colon of a *different* member first on the line, so the
/// old search took `publishConfig`'s colon; and a compact lockfile holds
/// one `"resolved"` member per package, so taking the first left the
/// rest. A string equal to the key that a `,`, `}`, `]` or the line's end
/// follows is a value, not a member; one that anything but a colon
/// follows, or whose member value is no string, is a miss.
fn scrub_json_line(line: &str, key: &'static str) -> LineOutcome {
    let name = key.trim_matches('"');
    let strings = json_strings(line);
    let mut spans = Vec::new();
    let mut routed = false;
    let mut missed = None;
    for (i, string) in strings.iter().enumerate() {
        if &line[string.clone()] != name {
            continue;
        }
        let after = string.end + 1;
        let colon = after + leading_whitespace_len(&line[after..]);
        match line[colon..].chars().next() {
            None | Some(',' | '}' | ']') => continue,
            Some(':') => {}
            Some(_) => {
                routed = true;
                missed = Some(key);
                continue;
            }
        }
        routed = true;
        let value = colon + 1 + leading_whitespace_len(&line[colon + 1..]);
        match strings.get(i + 1) {
            Some(next) if next.start == value + 1 => spans.push(next.clone()),
            _ => missed = Some(key),
        }
    }
    located(line, routed, &spans, missed)
}

/// The byte length of the whitespace `s` starts with.
fn leading_whitespace_len(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

const GEMFILE_SOURCE_KEY: &str = "source";

/// Scrub the URL argument of every Gemfile `source` on a line: a
/// `source` statement, and a `source:` option to `gem`.
///
/// The quoted run has to start at the first non-whitespace character
/// after `source`, and it ends at a quote of the *same* kind. The old
/// loop tried `"` before `'` and broke on the first quote character
/// anywhere on the line, so `source 'url' # see "runbook"` extracted
/// `runbook`. Every `source` on the line is read, not the first: a
/// second statement after `;`, or a `source:` option, held a credential
/// nothing examined. A `source` statement that opens the line routes it
/// and is a miss when its argument is not a quoted run, as before; a later
/// one is scrubbed when its quoted run is found.
fn scrub_gemfile_line(line: &str) -> LineOutcome {
    let indent_len = leading_whitespace_len(line);
    let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
    let mut routed = false;
    let mut missed = None;
    for (at, _) in line.match_indices(GEMFILE_SOURCE_KEY) {
        if spans.last().is_some_and(|s| at < s.end)
            || line[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        // `source` must be a whole word here, or `sources = [...]` would
        // be routed to a scrubber and then reported as unlocatable.
        let after = at + GEMFILE_SOURCE_KEY.len();
        let key_end = match line[after..].chars().next() {
            Some(':') => after + 1,
            Some(c) if c.is_whitespace() || c == '"' || c == '\'' => after,
            _ => continue,
        };
        let statement_opens_line = at == indent_len && key_end == after;
        match value_span_after_key(line, key_end, ValueSyntax::QuotedArgument) {
            Some(span) => {
                routed = true;
                spans.push(span);
            }
            None if statement_opens_line => {
                routed = true;
                missed = Some(GEMFILE_SOURCE_KEY);
            }
            None => {}
        }
    }
    located(line, routed, &spans, missed)
}

/// Byte ranges of every whitespace- or quote-delimited token on `line`
/// that carries a URL scheme.
fn url_spans(line: &str) -> Vec<std::ops::Range<usize>> {
    fn is_delimiter(c: char) -> bool {
        c.is_whitespace() || c == '"' || c == '\''
    }
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (i, c) in line.char_indices() {
        if is_delimiter(c) {
            if start < i && SCHEME_SEPARATOR_RE.is_match(&line[start..i]) {
                spans.push(start..i);
            }
            start = i + c.len_utf8();
        }
    }
    if start < line.len() && SCHEME_SEPARATOR_RE.is_match(&line[start..]) {
        spans.push(start..line.len());
    }
    spans
}

/// Scrub every credentialed URL on a Gemfile.lock line.
///
/// The old version did a single `find("://")`, so a line carrying two
/// credentialed URLs kept the second one — and, once the marker
/// detector landed, reported success while doing it. Replacement runs
/// in descending offset order so an earlier rewrite cannot invalidate a
/// later span, the same discipline the regex engine uses.
fn scrub_gemfile_lock_line(line: &str) -> LineOutcome {
    let spans = url_spans(line);
    if spans.is_empty() {
        return LineOutcome::NotMine;
    }
    let (out, written) = scrub_spans(line, &spans);
    LineOutcome::Rewritten(out, written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmSoftwareSection};
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
    use std::collections::BTreeMap;

    /// Every method this module renders has an ecosystem; a bare binary
    /// has none even though the collector sets its `lang`.
    #[test]
    fn language_ecosystem_follows_the_method_not_lang() {
        let with = |method: &str, lang: &str| NonRpmItem {
            method: method.into(),
            lang: lang.into(),
            ..Default::default()
        };
        for (method, ecosystem) in [
            (METHOD_PYTHON_VENV, "pip"),
            (METHOD_PIP_DIST_INFO, "pip"),
            (METHOD_NPM_LOCKFILE, "npm"),
            (METHOD_NPM_MANIFEST, "npm"),
            (METHOD_NPM_GLOBAL, "npm"),
            (METHOD_GEM_LOCKFILE, "gem"),
            (METHOD_GEM_SYSTEM, "gem"),
        ] {
            let item = with(method, "");
            assert_eq!(language_ecosystem(&item), Some(ecosystem), "{method}");
            assert!(is_language_env(&item), "{method}");
        }
        for (method, lang) in [("readelf (c/c++)", "c/c++"), ("readelf (go)", "go")] {
            let item = with(method, lang);
            assert_eq!(language_ecosystem(&item), None, "{method}");
            assert!(!is_language_env(&item), "{method}");
        }
    }

    /// `sanitize_for_comment` doubles quotes on top of the comment escaper,
    /// whose own cases are in `comment.rs`.
    #[test]
    fn sanitize_for_comment_doubles_quotes_and_escapes() {
        let cases = [
            ("plain", "plain"),
            ("it's", "it''s"),
            ("a\nb", "a\\nb"),
            ("a\u{2028}b", "a\\u{2028}b"),
            ("a\u{1b}b", "a\\u{1b}b"),
            ("tab\there", "tab\there"),
        ];
        for (input, sanitized) in cases {
            assert_eq!(sanitize_for_comment(input), sanitized, "{input:?}");
        }
    }

    /// The renderer must produce exactly one leading slash for any stored
    /// form the collector's `trim_start_matches('/')` can emit, including
    /// the doubled roots it normalizes away.
    #[test]
    fn absolute_path_restores_exactly_one_leading_slash() {
        let cases = [
            ("opt/app", "/opt/app"),
            ("/opt/app", "/opt/app"),
            ("//opt/app", "/opt/app"),
            ("///opt/app", "/opt/app"),
            ("", "/"),
        ];
        for (stored, expected) in cases {
            assert_eq!(
                absolute_path(stored),
                expected,
                "stored path {stored:?} must render as {expected:?}"
            );
        }
    }

    /// Build a minimal snapshot with given non-RPM items and optional RPM packages.
    fn test_snap(items: Vec<NonRpmItem>, rpm_names: &[&str]) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items,
            env_files: vec![],
        });
        if !rpm_names.is_empty() {
            snap.rpm = Some(RpmSection {
                packages_added: rpm_names
                    .iter()
                    .map(|n| PackageEntry {
                        name: n.to_string(),
                        version: "1.0".into(),
                        release: "1.el9".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        disposition: Disposition::included(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
        }
        snap
    }

    fn pip_venv_item(
        path: &str,
        confidence: &str,
        has_req: bool,
        packages: Vec<(&str, &str)>,
    ) -> NonRpmItem {
        let mut manifest_files = BTreeMap::new();
        if has_req {
            manifest_files.insert(
                "requirements.txt".to_string(),
                packages
                    .iter()
                    .map(|(n, v)| format!("{n}=={v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        NonRpmItem {
            path: path.into(),
            name: std::path::Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            method: METHOD_PYTHON_VENV.into(),
            confidence: confidence.into(),
            disposition: Disposition::from_bool(confidence == HIGH_CONFIDENCE),
            packages: packages
                .iter()
                .map(|(n, v)| LanguagePackage {
                    name: n.to_string(),
                    version: v.to_string(),
                    pinned: false,
                })
                .collect(),
            manifest_files,
            rpm_filtered: has_req,
            ..Default::default()
        }
    }

    fn npm_item(path: &str, confidence: &str) -> NonRpmItem {
        let mut manifest_files = BTreeMap::new();
        manifest_files.insert("package.json".to_string(), "{}".to_string());
        manifest_files.insert(
            "package-lock.json".to_string(),
            r#"{"lockfileVersion":3}"#.to_string(),
        );
        NonRpmItem {
            path: path.into(),
            name: std::path::Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            method: METHOD_NPM_LOCKFILE.into(),
            confidence: confidence.into(),
            disposition: Disposition::from_bool(confidence == HIGH_CONFIDENCE),
            manifest_files,
            ..Default::default()
        }
    }

    fn gem_item(path: &str, confidence: &str) -> NonRpmItem {
        let mut manifest_files = BTreeMap::new();
        manifest_files.insert(
            "Gemfile".to_string(),
            "source 'https://rubygems.org'".to_string(),
        );
        manifest_files.insert("Gemfile.lock".to_string(), "GEM\n  specs:\n".to_string());
        NonRpmItem {
            path: path.into(),
            name: std::path::Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            method: METHOD_GEM_LOCKFILE.into(),
            confidence: confidence.into(),
            disposition: Disposition::from_bool(confidence == HIGH_CONFIDENCE),
            manifest_files,
            ..Default::default()
        }
    }

    /// A redacted export must still write manifests the package manager can
    /// read. Assert on the staged file parsing as JSON, not on a substring:
    /// the quote-doubling defect shipped past a suite that only checked that
    /// the credential was gone and `REDACTED@host` was present.
    #[test]
    fn redacted_json_manifests_stage_as_parseable_json() {
        let lockfile = r#"{
  "name": "webapp",
  "lockfileVersion": 3,
  "packages": {
    "node_modules/private": {
      "version": "1.2.3",
      "resolved": "https://deploy:s3cret@npm.corp.example.com/private/-/private-1.2.3.tgz",
      "integrity": "sha512-abc123"
    },
    "node_modules/public": {
      "version": "4.5.6",
      "resolved": "https://registry.npmjs.org/public/-/public-4.5.6.tgz",
      "integrity": "sha512-def456"
    }
  }
}"#;
        let package_json = r#"{
  "name": "webapp",
  "publishConfig": {
    "registry": "https://deploy:s3cret@npm.corp.example.com/"
  }
}"#;

        let mut manifest_files = BTreeMap::new();
        manifest_files.insert("package-lock.json".to_string(), lockfile.to_string());
        manifest_files.insert("package.json".to_string(), package_json.to_string());
        let item = NonRpmItem {
            path: "/opt/webapp".into(),
            name: "webapp".into(),
            method: METHOD_NPM_LOCKFILE.into(),
            confidence: HIGH_CONFIDENCE.into(),
            disposition: Disposition::included(),
            manifest_files,
            ..Default::default()
        };

        let mut snap = test_snap(vec![item], &[]);
        snap.redaction_state = Some(RedactionState::FullyRedacted {
            redacted_by: "test".into(),
            config_hash: "deadbeef".into(),
        });

        let tmp = tempfile::tempdir().expect("tempdir");
        write_language_package_manifests(&snap, tmp.path()).expect("manifests must be written");

        let dir = tmp
            .path()
            .join("language-packages")
            .join("npm")
            .join(env_hash("/opt/webapp"));
        for filename in ["package-lock.json", "package.json"] {
            let staged = std::fs::read_to_string(dir.join(filename))
                .unwrap_or_else(|e| panic!("{filename} must be staged: {e}"));
            serde_json::from_str::<serde_json::Value>(&staged).unwrap_or_else(|e| {
                panic!("staged {filename} must be parseable JSON: {e}\n{staged}")
            });
            assert!(
                !staged.contains("s3cret"),
                "credential must be scrubbed from {filename}:\n{staged}"
            );
            assert!(
                staged.contains("REDACTED@npm.corp.example.com"),
                "scrubbed URL must keep its host in {filename}:\n{staged}"
            );
        }
    }

    #[test]
    fn pip_venv_high_confidence_renders_copy_and_run() {
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3"), ("requests", "2.31.0")],
            )],
            &["python3"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("COPY language-packages/pip/"),
            "must COPY requirements.txt: {output}"
        );
        assert!(
            output.contains("RUN python3 -m venv /opt/myapp/venv"),
            "must create venv with quoted path: {output}"
        );
        assert!(
            output.contains("pip install --no-cache-dir -r"),
            "must pip install from requirements: {output}"
        );
        // Must not be commented out.
        assert!(
            output.contains("\nRUN python3"),
            "RUN must not be commented out: {output}"
        );
    }

    #[test]
    fn pip_venv_medium_confidence_renders_commented_out() {
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                MEDIUM_CONFIDENCE,
                false,
                vec![("flask", "2.3.3"), ("requests", "2.31.0")],
            )],
            &["python3"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("# RUN python3 -m venv"),
            "medium confidence must be commented out: {output}"
        );
        assert!(
            output.contains("# Uncomment after verifying"),
            "must include uncomment guidance: {output}"
        );
        assert!(
            output.contains("flask==2.3.3"),
            "must include pinned packages: {output}"
        );
    }

    /// A venv with every package a venv tool may seed: pip, setuptools
    /// and wheel, mixed with the app's own, as measured on RHEL 9.8 where
    /// the line pinned `pip==21.3.1 setuptools==53.0.0`.
    const SEEDED_VENV_PACKAGES: [(&str, &str); 5] = [
        ("humanize", "4.13.0"),
        ("PIP", "21.3.1"),
        ("setuptools", "53.0.0"),
        ("tabulate", "0.9.0"),
        ("wheel", "0.37.1"),
    ];

    /// The medium-confidence venv line leaves out the venv's own pip, in
    /// any case: every new venv seeds pip. setuptools and wheel stay
    /// pinned, since a Python 3.12+ venv (RHEL 10) seeds pip alone. A venv
    /// holding only pip gets the placeholder.
    #[test]
    fn pip_venv_line_leaves_out_only_the_venvs_own_pip() {
        let cases = [
            (
                SEEDED_VENV_PACKAGES.to_vec(),
                "#     && /opt/myapp/venv/bin/pip install --no-cache-dir humanize==4.13.0 \
                 setuptools==53.0.0 tabulate==0.9.0 wheel==0.37.1",
            ),
            (
                vec![("pip", "21.3.1")],
                "#     && /opt/myapp/venv/bin/pip install --no-cache-dir <packages>",
            ),
        ];
        for (packages, want) in cases {
            let snap = test_snap(
                vec![pip_venv_item(
                    "/opt/myapp/venv",
                    MEDIUM_CONFIDENCE,
                    false,
                    packages,
                )],
                &["python3"],
            );
            let lines = language_package_lines(&snap);
            assert!(lines.iter().any(|l| l == want), "{want}\n{lines:#?}");
        }
    }

    /// The pip filter belongs to the medium-confidence venv line alone. With
    /// the same seed-holding package set, the system pip line keeps every
    /// pin, and a venv with a requirements.txt still installs from it with
    /// the manifest staged as collected.
    #[test]
    fn pip_seed_filter_stays_off_the_system_and_requirements_paths() {
        const ALL_PINS: &str =
            "humanize==4.13.0 PIP==21.3.1 setuptools==53.0.0 tabulate==0.9.0 wheel==0.37.1";

        let system = NonRpmItem {
            path: "/usr/lib/python3.9/site-packages".into(),
            name: "system-pip".into(),
            method: METHOD_PIP_DIST_INFO.into(),
            confidence: MEDIUM_CONFIDENCE.into(),
            disposition: Disposition::excluded(),
            packages: SEEDED_VENV_PACKAGES
                .iter()
                .map(|(n, v)| LanguagePackage {
                    name: n.to_string(),
                    version: v.to_string(),
                    pinned: false,
                })
                .collect(),
            ..Default::default()
        };
        let lines = language_package_lines(&test_snap(vec![system], &["python3"]));
        let want = format!("# RUN pip install --no-cache-dir {ALL_PINS}");
        assert!(lines.contains(&want), "{want}\n{lines:#?}");

        let venv = pip_venv_item(
            "/opt/myapp/venv",
            HIGH_CONFIDENCE,
            true,
            SEEDED_VENV_PACKAGES.to_vec(),
        );
        let manifest = venv.manifest_files["requirements.txt"].clone();
        let snap = test_snap(vec![venv], &["python3"]);
        let lines = language_package_lines(&snap);
        let want = "    && /opt/myapp/venv/bin/pip install --no-cache-dir -r /tmp/venv-requirements.txt \\";
        assert!(lines.iter().any(|l| l == want), "{want}\n{lines:#?}");
        assert!(
            !lines.iter().any(|l| l.contains("install humanize")),
            "the requirements path must not render an inline list:\n{lines:#?}"
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        write_language_package_manifests(&snap, tmp.path()).expect("manifests must be written");
        let staged = std::fs::read_to_string(
            tmp.path()
                .join("language-packages/pip")
                .join(env_hash("/opt/myapp/venv"))
                .join("requirements.txt"),
        )
        .expect("requirements.txt must be staged");
        assert_eq!(staged, manifest);
        assert!(staged.contains("PIP==21.3.1"), "{staged}");
    }

    #[test]
    fn pip_c_extension_emits_toolchain_warning() {
        let mut item = pip_venv_item(
            "/opt/myapp/venv",
            HIGH_CONFIDENCE,
            true,
            vec![("numpy", "1.24.0")],
        );
        item.has_c_extensions = true;
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: This environment contains packages with C extensions"),
            "must warn about C extensions: {output}"
        );
        assert!(
            output.contains("native compilation toolchains"),
            "must mention toolchains: {output}"
        );
    }

    #[test]
    fn npm_lockfile_renders_copy_and_npm_ci() {
        let snap = test_snap(vec![npm_item("/opt/myapp", HIGH_CONFIDENCE)], &["nodejs"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("COPY language-packages/npm/"),
            "must COPY npm manifests: {output}"
        );
        assert!(
            output.contains("package.json"),
            "must copy package.json: {output}"
        );
        assert!(
            output.contains("package-lock.json"),
            "must copy package-lock.json: {output}"
        );
        assert!(
            output.contains("npm ci --production"),
            "must run npm ci: {output}"
        );
    }

    #[test]
    fn gem_lockfile_renders_copy_and_bundle_install() {
        let snap = test_snap(vec![gem_item("/opt/myapp", HIGH_CONFIDENCE)], &["rubygems"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("COPY language-packages/gem/"),
            "must COPY gem manifests: {output}"
        );
        assert!(output.contains("Gemfile"), "must copy Gemfile: {output}");
        assert!(
            output.contains("Gemfile.lock"),
            "must copy Gemfile.lock: {output}"
        );
        assert!(
            output.contains("bundle config set --local deployment true && bundle install"),
            "must run bundle install with new syntax: {output}"
        );
    }

    #[test]
    fn missing_runtime_emits_warning_comment() {
        // pip items but no python3 in RPM list.
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["httpd"], // some RPM but not python3
        );
        let lines = language_package_lines(&snap);

        assert!(
            lines.iter().any(|l| l
                == "# WARNING: python3 not found in RPM package list. \
                    Add it before this section."),
            "must warn about missing python3: {lines:#?}"
        );
    }

    /// A package name is taken whole: `python3.11` is not `python3`, so
    /// it does not hide a missing python3. Names carry no arch suffix.
    #[test]
    fn a_dotted_package_name_is_not_read_as_its_prefix() {
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["python3.11", "httpd"],
        );
        let output = language_package_lines(&snap).join("\n");

        assert!(
            output.contains("WARNING: python3 not found"),
            "python3.11 must not stand in for python3: {output}"
        );
    }

    #[test]
    fn runtime_in_the_base_image_is_not_reported_missing() {
        // python3 ships in the base image, so it is not an added package;
        // the host added python3-pip on top of it.
        let mut snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["python3-pip"],
        );
        snap.baseline.packages = inspectah_core::test_support::base_packages(["python3", "bash"]);
        let output = language_package_lines(&snap).join("\n");

        assert!(
            !output.contains("WARNING: python3 not found"),
            "python3 in the base image must not be reported missing: {output}"
        );
    }

    #[test]
    fn medium_confidence_items_rendered_even_when_excluded() {
        // Medium confidence item with include: false — must still render (commented).
        let mut item = pip_venv_item(
            "/opt/myapp/venv",
            MEDIUM_CONFIDENCE,
            false,
            vec![("flask", "2.3.3")],
        );
        item.disposition = Disposition::excluded();

        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            !output.is_empty(),
            "excluded medium-confidence items must still produce output"
        );
        assert!(
            output.contains("# RUN python3"),
            "excluded item must render as commented-out: {output}"
        );
    }

    #[test]
    fn low_confidence_items_render_advisory_only() {
        // Low-confidence items should not produce executable or commented-out
        // install commands — they render as advisory comments only. In practice
        // low confidence should not occur after hardening, but we handle it
        // defensively.
        let item = NonRpmItem {
            path: "/opt/myapp/venv".into(),
            name: "venv".into(),
            method: METHOD_PYTHON_VENV.into(),
            confidence: "low".into(),
            disposition: Disposition::excluded(),
            ..Default::default()
        };
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        // Low confidence gets the medium-confidence commented-out treatment
        // (since it's neither high-confidence). This is fine — it will be
        // commented out and not executable.
        assert!(
            !output.contains("\nRUN ") && !output.contains("\nCOPY "),
            "low confidence must not produce active instructions: {output}"
        );
    }

    #[test]
    fn empty_snapshot_produces_no_lines() {
        let snap = InspectionSnapshot::new();
        let lines = language_package_lines(&snap);
        assert!(lines.is_empty(), "empty snapshot must produce no lines");
    }

    #[test]
    fn non_language_items_ignored() {
        // Binary items should not be processed by this module.
        let snap = test_snap(
            vec![NonRpmItem {
                path: "/opt/bin/myapp".into(),
                name: "myapp".into(),
                method: "binary".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            &[],
        );
        let lines = language_package_lines(&snap);
        assert!(
            lines.is_empty(),
            "binary items must not produce language package lines"
        );
    }

    #[test]
    fn system_pip_renders_commented_out() {
        let item = NonRpmItem {
            path: "/usr/lib/python3.9/site-packages".into(),
            name: "system-pip".into(),
            method: METHOD_PIP_DIST_INFO.into(),
            confidence: MEDIUM_CONFIDENCE.into(),
            disposition: Disposition::excluded(),
            packages: vec![
                LanguagePackage {
                    name: "flask".into(),
                    version: "2.3.3".into(),
                    pinned: false,
                },
                LanguagePackage {
                    name: "requests".into(),
                    version: "2.31.0".into(),
                    pinned: false,
                },
            ],
            rpm_filtered: true,
            ..Default::default()
        };
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("# pip packages: system"),
            "system pip must show 'system' label: {output}"
        );
        assert!(
            output.contains("# RUN pip install"),
            "system pip must be commented out: {output}"
        );
        assert!(
            output.contains("flask==2.3.3"),
            "must include pinned packages: {output}"
        );
    }

    #[test]
    fn runtime_warning_skipped_when_no_rpm_data() {
        // When there's no RPM section at all, skip the runtime warning —
        // we can't know what's installed.
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/myapp/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &[], // no RPM data
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            !output.contains("WARNING: python3 not found"),
            "should not warn when RPM section is absent: {output}"
        );
    }

    #[test]
    fn high_confidence_excluded_renders_commented_out() {
        // High-confidence item with include: false must NOT produce active
        // COPY/RUN — it should render commented-out like medium confidence.
        let mut item = pip_venv_item(
            "/opt/myapp/venv",
            HIGH_CONFIDENCE,
            true,
            vec![("flask", "2.3.3")],
        );
        item.disposition = Disposition::excluded();

        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        // Must not contain active (uncommented) COPY or RUN.
        assert!(
            !output.contains("\nCOPY "),
            "excluded high-confidence must not produce active COPY: {output}"
        );
        assert!(
            !output.contains("\nRUN "),
            "excluded high-confidence must not produce active RUN: {output}"
        );
        // Must still render as commented-out.
        assert!(
            output.contains("# RUN python3") || output.contains("# Uncomment"),
            "excluded high-confidence must render commented-out: {output}"
        );
    }

    #[test]
    fn pip_venv_normalizes_relative_path_to_absolute() {
        // The collector strips the leading slash; the renderer must restore it.
        let item = pip_venv_item(
            "opt/myapp/venv", // no leading slash — collector output shape
            HIGH_CONFIDENCE,
            true,
            vec![("flask", "2.3.3")],
        );
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("RUN python3 -m venv /opt/myapp/venv"),
            "must normalize path to absolute with quotes: {output}"
        );
        assert!(
            !output.contains("RUN python3 -m venv 'opt/"),
            "must not use relative path: {output}"
        );
    }

    /// A snapshot the previous binary wrote can hold a high-confidence npm
    /// item with one manifest. It renders as below high whatever its
    /// confidence string says, and the writer stages nothing for it, so no
    /// active `COPY` names a file the export lacks.
    #[test]
    fn a_high_confidence_npm_item_missing_a_manifest_renders_below_high() {
        for missing in NPM_MANIFESTS {
            let mut item = npm_item("/opt/legacy", HIGH_CONFIDENCE);
            item.manifest_files.remove(missing);
            let snap = test_snap(vec![item], &["nodejs"]);
            let output = language_package_lines(&snap).join("\n");

            assert!(
                output
                    .lines()
                    .all(|l| l.starts_with('#') || l.trim().is_empty()),
                "{missing} missing: nothing may be active:\n{output}"
            );
            assert!(
                output.contains(&format!("# Not captured from the source host: {missing}")),
                "{missing} missing: the block names it:\n{output}"
            );

            let dir = tempfile::tempdir().expect("tempdir");
            write_language_package_manifests(&snap, dir.path()).expect("write");
            assert!(
                !dir.path().join("language-packages").exists(),
                "{missing} missing: nothing is staged"
            );
        }
    }

    /// The below-high block is advice the operator can follow: it carries
    /// no `COPY` of a manifest, commented or not, because no export stages
    /// one for it.
    #[test]
    fn a_below_high_npm_block_offers_no_copy_of_an_unstaged_manifest() {
        let snap = test_snap(
            vec![npm_item("/opt/webapp", MEDIUM_CONFIDENCE)],
            &["nodejs"],
        );
        let output = language_package_lines(&snap).join("\n");

        assert!(!output.contains("COPY"), "{output}");
        assert!(!output.contains("Not captured"), "both are held:\n{output}");
        assert!(
            output.contains(
                "# RUN cd /opt/webapp && npm ci --production --cache /tmp/npm-cache && rm -rf /tmp/npm-cache /tmp/node-compile-cache"
            ),
            "{output}"
        );
    }

    #[test]
    fn high_confidence_excluded_npm_renders_commented_out() {
        let mut item = npm_item("/opt/webapp", HIGH_CONFIDENCE);
        item.disposition = Disposition::excluded();

        let snap = test_snap(vec![item], &["nodejs"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            !output.contains("\nCOPY "),
            "excluded high-confidence npm must not produce active COPY: {output}"
        );
        assert!(
            !output.contains("\nRUN "),
            "excluded high-confidence npm must not produce active RUN: {output}"
        );
        assert!(
            output.contains("# RUN cd") || output.contains("# COPY"),
            "excluded high-confidence npm must render commented-out: {output}"
        );
    }

    #[test]
    fn env_hash_used_in_paths() {
        let path = "/opt/myapp/venv";
        let expected_hash = env_hash(path);
        let snap = test_snap(
            vec![pip_venv_item(
                path,
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["python3"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains(&expected_hash),
            "must use env_hash for paths: expected {expected_hash} in output: {output}"
        );
    }

    #[test]
    fn system_site_packages_true_includes_flag() {
        let mut item = pip_venv_item(
            "/opt/myapp/venv",
            HIGH_CONFIDENCE,
            true,
            vec![("flask", "2.3.3")],
        );
        item.system_site_packages = true;
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("--system-site-packages"),
            "system_site_packages: true must include --system-site-packages flag: {output}"
        );
        assert!(
            output.contains("RUN python3 -m venv --system-site-packages /opt/myapp/venv"),
            "flag must appear in venv creation command with quoted path: {output}"
        );
    }

    #[test]
    fn system_site_packages_false_excludes_flag() {
        let mut item = pip_venv_item(
            "/opt/myapp/venv",
            HIGH_CONFIDENCE,
            true,
            vec![("flask", "2.3.3")],
        );
        item.system_site_packages = false;
        let snap = test_snap(vec![item], &["python3"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            !output.contains("--system-site-packages"),
            "system_site_packages: false must NOT include --system-site-packages flag: {output}"
        );
    }

    #[test]
    fn gem_high_confidence_uses_new_bundler_syntax() {
        let snap = test_snap(vec![gem_item("/opt/myapp", HIGH_CONFIDENCE)], &["rubygems"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("bundle config set --local deployment true"),
            "must use new bundle config syntax: {output}"
        );
        assert!(
            output.contains("&& bundle install"),
            "must follow with bundle install: {output}"
        );
    }

    #[test]
    fn gem_high_confidence_does_not_use_deprecated_flag() {
        let snap = test_snap(vec![gem_item("/opt/myapp", HIGH_CONFIDENCE)], &["rubygems"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            !output.contains("bundle install --deployment"),
            "must NOT use deprecated --deployment flag: {output}"
        );
    }

    /// System gems collect no Gemfile or Gemfile.lock, so they render a
    /// commented `gem install` list, never the bundler recipe whose `COPY`
    /// lines name manifests the export does not stage. Every confidence a
    /// snapshot can hold is covered: medium, as an ownership-checked scan
    /// writes it for an environment of only unowned gems, and high, which
    /// no scan writes but which must still not render active.
    #[test]
    fn system_gems_render_gem_install_not_a_gemfile_recipe() {
        const INJECTED: &str = "RUN echo pwned-via-gem-name";
        for confidence in [MEDIUM_CONFIDENCE, HIGH_CONFIDENCE] {
            let item = NonRpmItem {
                path: "usr/share/gems".into(),
                name: "system-gems".into(),
                method: METHOD_GEM_SYSTEM.into(),
                confidence: confidence.into(),
                disposition: Disposition::from_bool(confidence == HIGH_CONFIDENCE),
                packages: vec![
                    LanguagePackage {
                        name: "rake".into(),
                        version: "13.0.6".into(),
                        pinned: false,
                    },
                    LanguagePackage {
                        name: format!("sinatra\n{INJECTED}"),
                        version: "3.1.0".into(),
                        pinned: false,
                    },
                ],
                rpm_filtered: true,
                ..Default::default()
            };
            let snap = test_snap(vec![item], &["rubygems"]);
            let output = language_package_lines(&snap).join("\n");

            assert!(
                output.contains("# gem packages: system (detected via gem list, RPM-filtered)"),
                "{confidence}: {output}"
            );
            assert!(
                output.contains(&format!(
                    "# RUN gem install rake:13.0.6 sinatra\\n{INJECTED}:3.1.0"
                )),
                "{confidence}: the gem list renders as a commented install: {output}"
            );
            assert!(
                !output.contains("Gemfile") && !output.contains("bundle"),
                "{confidence}: a system gem has no Gemfile to copy: {output}"
            );
            assert!(
                active_lines(&output).is_empty(),
                "{confidence}: a system gem block emits no active instruction: {output}"
            );
        }
    }

    /// A system gem whose version is not a plain gem version never reaches
    /// the install line. Before review, `bundler (default: 2.4.19)`
    /// collected as version `default: 2.4.19` and rendered
    /// `# RUN gem install bundler:default: 2.4.19`, which RubyGems reads
    /// as two gem names. Such an entry renders as an advisory instead.
    #[test]
    fn system_gem_with_a_version_that_is_not_plain_renders_as_an_advisory() {
        let gem = |name: &str, version: &str| LanguagePackage {
            name: name.into(),
            version: version.into(),
            pinned: false,
        };
        let cases = [
            (
                vec![gem("rake", "13.0.6"), gem("bundler", "default: 2.4.19")],
                Some("# RUN gem install rake:13.0.6"),
            ),
            (
                vec![
                    gem("bundler", "default: 2.4.19"),
                    gem("json", "2.6.3, 2.6.1"),
                ],
                None,
            ),
        ];
        for (packages, install_line) in cases {
            let refused: Vec<LanguagePackage> = packages
                .iter()
                .filter(|p| p.name != "rake")
                .cloned()
                .collect();
            let item = NonRpmItem {
                path: "usr/share/gems".into(),
                name: "system-gems".into(),
                method: METHOD_GEM_SYSTEM.into(),
                confidence: MEDIUM_CONFIDENCE.into(),
                disposition: Disposition::included(),
                packages,
                rpm_filtered: true,
                ..Default::default()
            };
            let snap = test_snap(vec![item], &["rubygems"]);
            let lines = language_package_lines(&snap);
            let output = lines.join("\n");

            let install: Vec<&String> = lines
                .iter()
                .filter(|l| l.starts_with("# RUN gem install"))
                .collect();
            assert_eq!(
                install.first().map(|l| l.as_str()),
                install_line,
                "{output}"
            );
            assert!(install.len() <= 1, "{output}");
            for p in refused {
                assert!(
                    output.contains(&format!(
                        "# Not in the install list, version is not a plain gem version: {} ({})",
                        p.name, p.version
                    )),
                    "{}: {output}",
                    p.name
                );
            }
        }
    }

    #[test]
    fn gem_medium_confidence_uses_new_bundler_syntax() {
        let snap = test_snap(
            vec![gem_item("/opt/myapp", MEDIUM_CONFIDENCE)],
            &["rubygems"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains(
                "# RUN cd /opt/myapp && bundle config set --local deployment true && bundle install"
            ),
            "medium confidence commented version must use new syntax with quoted path: {output}"
        );
        assert!(
            !output.contains("bundle install --deployment"),
            "must NOT use deprecated --deployment flag: {output}"
        );
    }

    // ---------------------------------------------------------------------------
    // npm global tests
    // ---------------------------------------------------------------------------

    fn npm_global_item(
        path: &str,
        confidence: &str,
        packages: Vec<(&str, &str, bool)>,
    ) -> NonRpmItem {
        use inspectah_core::util::METHOD_NPM_GLOBAL;
        NonRpmItem {
            path: path.into(),
            name: "npm-global".into(),
            method: METHOD_NPM_GLOBAL.into(),
            confidence: confidence.into(),
            disposition: Disposition::from_bool(confidence == HIGH_CONFIDENCE),
            packages: packages
                .iter()
                .map(|(n, v, pinned)| LanguagePackage {
                    name: n.to_string(),
                    version: v.to_string(),
                    pinned: *pinned,
                })
                .collect(),
            ..Default::default()
        }
    }

    /// In a bootc image `/root` is `/var/roothome`, so a download cache a
    /// build step leaves in root's home is image `/var` content: dead weight
    /// that `bootc container lint` flags under `var-tmpfiles`. Every pip and
    /// npm command this renderer emits, active or commented, must leave none.
    /// Every npm command must also remove the Node compile cache Node 22
    /// leaves in `/tmp`, which the lint flags under `nonempty-run-tmp`.
    #[test]
    fn every_pip_and_npm_command_leaves_no_cache_in_root_home() {
        let system_pip = |packages: Vec<LanguagePackage>| NonRpmItem {
            path: "/usr/lib/python3.9/site-packages".into(),
            name: "system-pip".into(),
            method: METHOD_PIP_DIST_INFO.into(),
            confidence: MEDIUM_CONFIDENCE.into(),
            disposition: Disposition::excluded(),
            packages,
            ..Default::default()
        };
        let mut npm_medium = npm_item("/opt/other", MEDIUM_CONFIDENCE);
        npm_medium.disposition = Disposition::excluded();
        let snap = test_snap(
            vec![
                pip_venv_item(
                    "/opt/myapp/venv",
                    HIGH_CONFIDENCE,
                    true,
                    vec![("flask", "2.3.3")],
                ),
                pip_venv_item(
                    "/opt/med/venv",
                    MEDIUM_CONFIDENCE,
                    false,
                    vec![("flask", "2.3.3")],
                ),
                pip_venv_item("/opt/empty/venv", MEDIUM_CONFIDENCE, false, vec![]),
                system_pip(vec![LanguagePackage {
                    name: "requests".into(),
                    version: "2.31.0".into(),
                    pinned: false,
                }]),
                system_pip(vec![]),
                npm_item("/opt/webapp", HIGH_CONFIDENCE),
                npm_medium,
                npm_global_item(
                    "/usr/local/lib/node_modules",
                    HIGH_CONFIDENCE,
                    vec![("pm2", "5.3.0", false)],
                ),
                npm_global_item(
                    "/usr/lib/node_modules",
                    MEDIUM_CONFIDENCE,
                    vec![("typescript", "5.4.2", false)],
                ),
            ],
            &["python3", "nodejs"],
        );
        let output = language_package_lines(&snap).join("\n");

        let (mut pip_lines, mut npm_lines) = (0, 0);
        for line in output.lines() {
            let command = line.trim_start_matches('#').trim_start();
            if command.contains("pip install") {
                pip_lines += 1;
                assert!(
                    command.contains("pip install --no-cache-dir "),
                    "pip line keeps a cache in /root/.cache/pip: {line:?}\n{output}"
                );
            }
            if command.contains("npm ci") || command.contains("npm install") {
                npm_lines += 1;
                let cleanup = command
                    .rsplit_once(" && rm -rf ")
                    .map(|(_, paths)| paths.split(' ').collect::<Vec<_>>())
                    .unwrap_or_default();
                assert!(
                    command.contains(" --cache /tmp/npm-cache ")
                        && cleanup.contains(&"/tmp/npm-cache"),
                    "npm line keeps a cache in /root/.npm: {line:?}\n{output}"
                );
                assert!(
                    cleanup.contains(&"/tmp/node-compile-cache"),
                    "npm line keeps Node's compile cache in /tmp: {line:?}\n{output}"
                );
            }
        }
        // Five pip forms (active venv, commented venv with and without a
        // list, system pip with and without one) and four npm forms.
        assert_eq!(
            (pip_lines, npm_lines),
            (5, 4),
            "the fixture must reach every pip and npm line: {output}"
        );
    }

    #[test]
    fn npm_global_rendered_unpinned_by_default() {
        let snap = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", false), ("typescript", "5.4.2", false)],
            )],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("RUN npm install -g --cache /tmp/npm-cache -- pm2 typescript"),
            "unpinned packages must not include version: {output}"
        );
        assert!(
            !output.contains("@5.3.0") && !output.contains("@5.4.2"),
            "unpinned packages must not have versions: {output}"
        );
    }

    #[test]
    fn npm_global_rendered_pinned() {
        let snap = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", true), ("typescript", "5.4.2", true)],
            )],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains(
                "RUN npm install -g --cache /tmp/npm-cache -- pm2@5.3.0 typescript@5.4.2"
            ),
            "pinned packages must include version: {output}"
        );
    }

    #[test]
    fn npm_global_mixed_pin_state() {
        let snap = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", true), ("typescript", "5.4.2", false)],
            )],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("pm2@5.3.0"),
            "pinned package must include version: {output}"
        );
        assert!(
            !output.contains("typescript@"),
            "unpinned package must not include version: {output}"
        );
        assert!(
            output.contains("RUN npm install -g --cache /tmp/npm-cache -- pm2@5.3.0 typescript"),
            "mixed pin state must be respected: {output}"
        );
    }

    #[test]
    fn npm_global_scoped_package_rendering() {
        let snap = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("@angular/cli", "17.0.0", false)],
            )],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("RUN npm install -g --cache /tmp/npm-cache -- @angular/cli"),
            "scoped packages must be rendered correctly: {output}"
        );
    }

    #[test]
    fn npm_global_excluded_renders_commented_out() {
        let mut item = npm_global_item(
            "/usr/local/lib/node_modules",
            HIGH_CONFIDENCE,
            vec![("pm2", "5.3.0", false)],
        );
        item.disposition = Disposition::excluded();

        let snap = test_snap(vec![item], &["nodejs"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("# RUN npm install -g"),
            "excluded npm globals must be commented out: {output}"
        );
        assert!(
            !output.contains("\nRUN npm install -g"),
            "excluded npm globals must not produce active RUN: {output}"
        );
    }

    #[test]
    fn npm_global_c_extension_warning() {
        let mut item = npm_global_item(
            "/usr/local/lib/node_modules",
            HIGH_CONFIDENCE,
            vec![("node-sass", "8.0.0", false)],
        );
        item.has_c_extensions = true;

        let snap = test_snap(vec![item], &["nodejs"]);
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: environment contains native addons"),
            "must warn about native addons: {output}"
        );
        assert!(
            output.contains("build tools (gcc, node-gyp) may be needed"),
            "must mention build tools: {output}"
        );
    }

    #[test]
    fn npm_global_pinned_field_does_not_affect_pip_gem() {
        // Verify that existing pip/gem rendering is unchanged by the pinned field.
        // Use medium-confidence pip (dist-info) which renders package list inline.
        let pip_item = NonRpmItem {
            path: "/usr/lib/python3.9/site-packages".into(),
            name: "system-pip".into(),
            method: METHOD_PIP_DIST_INFO.into(),
            confidence: MEDIUM_CONFIDENCE.into(),
            disposition: Disposition::excluded(),
            packages: vec![
                LanguagePackage {
                    name: "flask".into(),
                    version: "2.3.3".into(),
                    pinned: false,
                },
                LanguagePackage {
                    name: "requests".into(),
                    version: "2.31.0".into(),
                    pinned: false,
                },
            ],
            rpm_filtered: true,
            ..Default::default()
        };

        let snap = test_snap(
            vec![pip_item, gem_item("/opt/gemapp", HIGH_CONFIDENCE)],
            &["python3", "rubygems"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        // pip should still use == syntax, not @
        assert!(
            output.contains("flask==2.3.3"),
            "pip must use == syntax: {output}"
        );
        assert!(
            !output.contains("flask@2.3.3"),
            "pip must not use @ syntax: {output}"
        );

        // gem should still use bundle install, not version pins
        assert!(
            output.contains("bundle install"),
            "gem must use bundle install: {output}"
        );
    }

    // ---------------------------------------------------------------------------
    // Shell injection safety tests
    // ---------------------------------------------------------------------------

    #[test]
    fn pip_path_with_spaces_renders_with_quotes() {
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/my app/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["python3"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("RUN python3 -m venv '/opt/my app/venv'"),
            "path with spaces must be single-quoted: {output}"
        );
        assert!(
            output.contains("'/opt/my app/venv'/bin/pip install"),
            "path in pip install must be quoted: {output}"
        );
    }

    #[test]
    fn pip_path_with_single_quote_is_rejected() {
        let snap = test_snap(
            vec![pip_venv_item(
                "/opt/user's/venv",
                HIGH_CONFIDENCE,
                true,
                vec![("flask", "2.3.3")],
            )],
            &["python3"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: path contains unsafe characters, skipping"),
            "path with single quote must be rejected: {output}"
        );
        assert!(
            !output.contains("RUN python3 -m venv"),
            "rejected path must not render RUN: {output}"
        );
        assert!(
            output.contains("/opt/user''s/venv"),
            "sanitized path must escape single quotes: {output}"
        );
    }

    #[test]
    fn npm_path_with_newline_is_rejected() {
        let snap = test_snap(
            vec![npm_item("/opt/app\ndir", HIGH_CONFIDENCE)],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: path contains unsafe characters, skipping"),
            "path with newline must be rejected: {output}"
        );
        assert!(
            !output.contains("RUN cd"),
            "rejected path must not render RUN: {output}"
        );
        assert!(
            output.contains(r"\n"),
            "sanitized path must escape newlines: {output}"
        );
    }

    #[test]
    fn npm_global_package_with_shell_metachar_is_rejected() {
        let snap = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", false), ("evil';rm -rf /", "1.0.0", false)],
            )],
            &["nodejs"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: 1 package(s) skipped due to unsafe characters"),
            "must warn about rejected packages: {output}"
        );
        assert!(
            output.contains("RUN npm install -g --cache /tmp/npm-cache -- pm2"),
            "safe package must still render: {output}"
        );
        assert!(
            !output.contains("evil"),
            "unsafe package must not appear in command: {output}"
        );
    }

    /// The npm-global install line interpolates host-supplied package
    /// names and versions into a `RUN`. A blacklist there is structurally
    /// incomplete (`>`, `<`, `(`, `*`, `{` and a bare space all passed it),
    /// so each token is single-quoted and this asserts on the rendered
    /// output, not on what the guard returns: the only active line is the
    /// install, carrying every token inside quotes. Inverting the old
    /// guard test to match the narrowed predicate, rather than quoting
    /// first, would ship a live command injection with a green suite.
    #[test]
    fn npm_global_tokens_cannot_escape_their_install_command() {
        let metachar_names = [
            "pm2;id",
            "pm2 rm -rf /",
            "pm2>/etc/passwd",
            "pm2<in",
            "pm2$(id)",
            "pm2`id`",
            "pm2|id",
            "pm2&id",
            "pm2*",
            "pm2(x)",
            "pm2{a,b}",
            "pm2#x",
            "pm2\tx",
        ];
        for evil in metachar_names {
            let snap = test_snap(
                vec![npm_global_item(
                    "/usr/local/lib/node_modules",
                    HIGH_CONFIDENCE,
                    vec![("pm2", "5.3.0", true), (evil, "1.0.0", true)],
                )],
                &["nodejs"],
            );
            let output = language_package_lines(&snap).join("\n");
            let expected = format!(
                "RUN npm install -g --cache /tmp/npm-cache -- pm2@5.3.0 '{evil}@1.0.0' && rm -rf /tmp/npm-cache /tmp/node-compile-cache"
            );
            assert_eq!(
                active_lines(&output),
                vec![expected.as_str()],
                "{evil:?}: the quoted install must be the only active line: {output}"
            );
        }

        // The quote and the newline still break out of the literal, so a
        // token carrying either is refused and never reaches the line.
        for evil in ["evil'name", "evil\nname"] {
            let snap = test_snap(
                vec![npm_global_item(
                    "/usr/local/lib/node_modules",
                    HIGH_CONFIDENCE,
                    vec![("pm2", "5.3.0", false), (evil, "1.0.0", false)],
                )],
                &["nodejs"],
            );
            let output = language_package_lines(&snap).join("\n");
            assert!(
                output.contains("WARNING: 1 package(s) skipped due to unsafe characters"),
                "{evil:?}: must warn about the rejected package: {output}"
            );
            assert_eq!(
                active_lines(&output),
                vec![
                    "RUN npm install -g --cache /tmp/npm-cache -- pm2 && rm -rf /tmp/npm-cache /tmp/node-compile-cache"
                ],
                "{evil:?}: {output}"
            );
            assert!(!output.contains("evil"), "{evil:?}: {output}");
        }

        // Ordinary package-name punctuation, a scope and a version spec
        // render bare: quoting a word that does not need it suggests it
        // does.
        for name in [
            "@angular/cli",
            "node-sass",
            "socket.io",
            "left_pad",
            "@types/node@20.1.0",
        ] {
            let snap = test_snap(
                vec![npm_global_item(
                    "/usr/local/lib/node_modules",
                    HIGH_CONFIDENCE,
                    vec![(name, "1.0.0", false)],
                )],
                &["nodejs"],
            );
            let output = language_package_lines(&snap).join("\n");
            let expected = format!(
                "RUN npm install -g --cache /tmp/npm-cache -- {name} && rm -rf /tmp/npm-cache /tmp/node-compile-cache"
            );
            assert_eq!(active_lines(&output), vec![expected.as_str()], "{output}");
        }
    }

    /// A manifest file name is a snapshot key joined onto the environment's
    /// directory: an absolute key replaces that directory and `..` leaves
    /// it. Only a single ordinary component is written; the legitimate
    /// manifest beside a refused one still is.
    #[test]
    fn manifest_names_cannot_write_outside_the_export() {
        use crate::render::victim_sandbox::VictimSandbox;
        use inspectah_core::util::METHOD_PYTHON_VENV;

        let s = VictimSandbox::new();
        let victim = s.victim().to_string_lossy().into_owned();
        let mut manifest_files = BTreeMap::new();
        for hostile in [
            victim.as_str(),
            "../../../../victim/authorized_keys",
            "../../../../victim/planted",
            ".",
            "..",
            "sub/requirements.txt",
        ] {
            manifest_files.insert(hostile.to_string(), "PWNED".to_string());
        }
        manifest_files.insert("requirements.txt".to_string(), "flask==3.0\n".to_string());
        let snap = InspectionSnapshot {
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/opt/app/venv".into(),
                    name: "venv".into(),
                    method: METHOD_PYTHON_VENV.into(),
                    confidence: HIGH_CONFIDENCE.into(),
                    disposition: Disposition::included(),
                    manifest_files,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let before = s.outside();
        let result = write_language_package_manifests(&snap, &s.out());
        s.assert_contained(&before, "manifest names");
        result.expect("a refused name is skipped, not an error");

        let dir = s
            .out()
            .join("language-packages/pip")
            .join(env_hash("/opt/app/venv"));
        assert_eq!(
            std::fs::read_to_string(dir.join("requirements.txt")).expect("kept manifest"),
            "flask==3.0\n"
        );
        let written: Vec<_> = std::fs::read_dir(&dir)
            .expect("read env dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(
            written,
            vec!["requirements.txt"],
            "only the plain name is written"
        );
    }

    /// Quoting stops the shell, not npm: a token such as `--prefix=/x`
    /// still parses as an npm option and moves the install. Every token
    /// renders after `--`, which ends npm's option parsing, on the active
    /// line and on the commented one.
    #[test]
    fn npm_global_option_like_tokens_render_after_the_separator() {
        for (confidence, expected) in [
            (
                HIGH_CONFIDENCE,
                "RUN npm install -g --cache /tmp/npm-cache -- pm2 --prefix=/x && rm -rf /tmp/npm-cache /tmp/node-compile-cache",
            ),
            (
                MEDIUM_CONFIDENCE,
                "# RUN npm install -g --cache /tmp/npm-cache -- pm2 --prefix=/x && rm -rf /tmp/npm-cache /tmp/node-compile-cache",
            ),
        ] {
            let mut item = npm_global_item(
                "/usr/local/lib/node_modules",
                confidence,
                vec![("pm2", "5.3.0", false), ("--prefix=/x", "1.0.0", false)],
            );
            item.disposition = Disposition::included();
            let snap = test_snap(vec![item], &["nodejs"]);
            let output = language_package_lines(&snap).join("\n");
            assert!(
                output.lines().any(|l| l == expected),
                "{confidence}: expected {expected:?} in: {output}"
            );
        }
    }

    /// Paths render inside single quotes, so shell metacharacters in them
    /// are inert and must not cost the user the environment: real paths
    /// such as `/opt/app$canary/venv` and `/srv/a&b/webapp` rendered in
    /// beta.1 and were skipped once the predicate widened. The quote and
    /// the newline break the literal and stay rejected.
    #[test]
    fn quoted_paths_keep_shell_metacharacters_and_still_render() {
        let rendered = [
            ("semicolon", "/opt/ev;il/venv"),
            ("dollar", "/opt/app$canary/venv"),
            ("backtick", "/opt/ev`il`/venv"),
            ("pipe", "/opt/ev|il/venv"),
            ("ampersand", "/srv/a&b/venv"),
            ("redirect", "/opt/ev>il/venv"),
            ("space", "/opt/my app-1.0/venv"),
        ];
        for (label, path) in rendered {
            let snap = test_snap(
                vec![pip_venv_item(
                    path,
                    HIGH_CONFIDENCE,
                    true,
                    vec![("flask", "2.3.3")],
                )],
                &["python3"],
            );
            let output = language_package_lines(&snap).join("\n");

            assert!(
                output.contains(&format!("RUN python3 -m venv '{path}' \\")),
                "{label}: metacharacters inside single quotes are inert: {output}"
            );
            assert!(
                !output.contains("path contains unsafe characters"),
                "{label}: path must not be rejected: {output}"
            );
        }

        let rejected = [
            ("single quote", "/opt/ev'il/venv"),
            ("newline", "/opt/ev\nil/venv"),
        ];
        for (label, path) in rejected {
            let snap = test_snap(
                vec![pip_venv_item(
                    path,
                    HIGH_CONFIDENCE,
                    true,
                    vec![("flask", "2.3.3")],
                )],
                &["python3"],
            );
            let output = language_package_lines(&snap).join("\n");

            assert!(
                output.contains("WARNING: path contains unsafe characters, skipping"),
                "{label}: path must be rejected: {output}"
            );
            assert!(
                !output.contains("RUN python3 -m venv"),
                "{label}: rejected path must not render a RUN line: {output}"
            );
        }
    }

    #[test]
    fn gem_path_with_spaces_renders_with_quotes() {
        let snap = test_snap(
            vec![gem_item("/opt/my project", HIGH_CONFIDENCE)],
            &["rubygems"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        assert!(
            output.contains("COPY language-packages/gem/"),
            "must COPY gem files: {output}"
        );
        assert!(
            output.contains("'/opt/my project'/Gemfile"),
            "path with spaces must be quoted in COPY: {output}"
        );
        assert!(
            output.contains("RUN cd '/opt/my project'"),
            "path with spaces must be quoted in RUN: {output}"
        );
    }

    #[test]
    fn normal_paths_still_render_correctly() {
        let snap = test_snap(
            vec![
                pip_venv_item(
                    "/opt/app/venv",
                    HIGH_CONFIDENCE,
                    true,
                    vec![("flask", "2.3.3")],
                ),
                npm_item("/opt/webapp", HIGH_CONFIDENCE),
                gem_item("/opt/gemapp", HIGH_CONFIDENCE),
            ],
            &["python3", "nodejs", "rubygems"],
        );
        let lines = language_package_lines(&snap);
        let output = lines.join("\n");

        // All should render without warnings.
        assert!(
            !output.contains("WARNING: path contains unsafe"),
            "normal paths must not trigger warnings: {output}"
        );
        // A path with no shell characters renders bare; only one that
        // needs quoting is quoted.
        assert!(
            output.contains("RUN python3 -m venv /opt/app/venv"),
            "a shell-safe pip path must render bare: {output}"
        );
        assert!(
            output.contains("RUN cd /opt/webapp"),
            "a shell-safe npm path must render bare: {output}"
        );
        assert!(
            output.contains("RUN cd /opt/gemapp"),
            "a shell-safe gem path must render bare: {output}"
        );
    }

    #[test]
    fn npm_global_runtime_check() {
        // Test 1: nodejs absent from RPM list → warning emitted
        let snap_no_nodejs = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", false)],
            )],
            &["httpd"], // some RPM but not nodejs
        );
        let lines = language_package_lines(&snap_no_nodejs);
        let output = lines.join("\n");

        assert!(
            output.contains("WARNING: nodejs not found in RPM package list"),
            "must warn when nodejs absent: {output}"
        );

        // Test 2: nodejs present → no warning
        let snap_with_nodejs = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", false)],
            )],
            &["nodejs"],
        );
        let lines_with_nodejs = language_package_lines(&snap_with_nodejs);
        let output_with_nodejs = lines_with_nodejs.join("\n");

        assert!(
            !output_with_nodejs.contains("WARNING: nodejs not found"),
            "must NOT warn when nodejs present: {output_with_nodejs}"
        );

        // Test 3: no RPM data at all → no warning
        let snap_no_rpm = test_snap(
            vec![npm_global_item(
                "/usr/local/lib/node_modules",
                HIGH_CONFIDENCE,
                vec![("pm2", "5.3.0", false)],
            )],
            &[], // no RPM data
        );
        let lines_no_rpm = language_package_lines(&snap_no_rpm);
        let output_no_rpm = lines_no_rpm.join("\n");

        assert!(
            !output_no_rpm.contains("WARNING: nodejs not found"),
            "must NOT warn when no RPM data: {output_no_rpm}"
        );
    }

    /// The venv directory name lands in `/tmp/<name>-requirements.txt`,
    /// which sits outside the quotes the path itself gets. Unquoted, a
    /// plain space gives `COPY` three arguments and hands `pip install -r`
    /// a stray token: a broken build from a legal path. The existing
    /// `pip_path_with_spaces_renders_with_quotes` misses this because its
    /// space is in a parent directory, so the name comes out clean.
    ///
    /// `contains_unsafe_chars` refuses only `'` and line terminators, so
    /// names carrying `$` or `;` render too, and this proves `$(id)` cannot
    /// reach a `RUN` line unquoted. The quoting is what made that narrowing
    /// safe.
    #[test]
    fn venv_directory_name_is_quoted_at_its_own_interpolation_sites() {
        for name in [
            "my venv",
            "venv(x)",
            "venv>out",
            "venv*",
            "ve$(id)nv",
            "venv;id",
        ] {
            let path = format!("/opt/app/{name}");
            let snap = test_snap(
                vec![pip_venv_item(
                    &path,
                    HIGH_CONFIDENCE,
                    true,
                    vec![("flask", "2.3.3")],
                )],
                &["python3"],
            );
            let output = language_package_lines(&snap).join("\n");

            assert!(
                !output.contains(&format!(" /tmp/{name}")),
                "{name}: the temp path must never be interpolated unquoted: {output}"
            );

            for site in [
                format!("requirements.txt '/tmp/{name}-requirements.txt'"),
                format!("pip install --no-cache-dir -r '/tmp/{name}-requirements.txt'"),
                format!("rm '/tmp/{name}-requirements.txt'"),
            ] {
                assert!(
                    output.contains(&site),
                    "{name}: expected quoted interpolation {site:?}: {output}"
                );
            }
        }
    }

    // ---------------------------------------------------------------------------
    // Comment-escape tests
    //
    // Values that only ever land in comments still reach the build if they
    // carry a newline: the newline closes the comment and the remainder
    // becomes an active instruction. These tests assert on the rendered
    // output, because the output is the contract.
    // ---------------------------------------------------------------------------

    /// The instructions a build would actually execute: everything that is
    /// neither a comment nor a blank separator.
    fn active_lines(output: &str) -> Vec<&str> {
        output
            .lines()
            .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
            .collect()
    }

    /// A path or package name holding any line terminator renders no active
    /// line. Single quotes make every other character inert to the shell,
    /// but not to whatever reads the Containerfile's lines: a carriage
    /// return or U+2028 inside the quotes is still a line break to a
    /// terminal, and the build parser's handling of the non-newline ones
    /// is unverified.
    #[test]
    fn every_line_terminator_refuses_the_active_lines() {
        const INJECTED: &str = "RUN echo pwned";
        for terminator in LINE_TERMINATORS {
            let value = format!("x{terminator}{INJECTED}");
            let path = format!("/opt/app/{value}");
            for (label, item, runtime) in [
                (
                    "pip venv",
                    pip_venv_item(&path, HIGH_CONFIDENCE, true, vec![("flask", "2.3.3")]),
                    "python3",
                ),
                ("npm project", npm_item(&path, HIGH_CONFIDENCE), "nodejs"),
                ("gem project", gem_item(&path, HIGH_CONFIDENCE), "rubygems"),
                (
                    "npm global package",
                    npm_global_item(
                        "/usr/local/lib/node_modules",
                        HIGH_CONFIDENCE,
                        vec![(value.as_str(), "1.0.0", false)],
                    ),
                    "nodejs",
                ),
            ] {
                let output = language_package_lines(&test_snap(vec![item], &[runtime])).join("\n");
                for line in active_lines(&output) {
                    assert!(
                        !line.contains(INJECTED),
                        "{label} {terminator:?}: the value reached an active line {line:?}: \
                         {output}"
                    );
                }
                assert!(
                    output.contains("unsafe characters"),
                    "{label} {terminator:?}: the value must be refused: {output}"
                );
            }
        }
    }

    /// The npm-global prefix is interpolated into a comment line and was
    /// guarded by nothing at all — not the path predicate the other
    /// renderers apply, not the token guard applied to the package list
    /// beside it. A newline in it emits an arbitrary active `RUN`.
    #[test]
    fn npm_global_prefix_newline_cannot_emit_an_active_instruction() {
        const INJECTED: &str = "RUN echo pwned-via-prefix";
        for confidence in [HIGH_CONFIDENCE, MEDIUM_CONFIDENCE] {
            let snap = test_snap(
                vec![npm_global_item(
                    &format!("/usr/local/lib/node_modules\n{INJECTED}"),
                    confidence,
                    vec![("pm2", "5.3.0", false)],
                )],
                &["nodejs"],
            );
            let output = language_package_lines(&snap).join("\n");

            for line in active_lines(&output) {
                assert!(
                    line.starts_with("RUN npm install -g "),
                    "{confidence}: the npm install is the only instruction this \
                     renderer may emit, got {line:?}: {output}"
                );
            }
            assert!(
                output.contains(&format!(r"\n{INJECTED}")),
                "{confidence}: the newline must be escaped into the comment: {output}"
            );
        }
    }

    /// `pinned_package_list` joins raw package names into commented-out
    /// `RUN` lines. pip package names come from `.dist-info` directory
    /// names, and app-owned venvs under `/opt` are routinely writable by a
    /// non-root service account, so the value is attacker-influenced.
    #[test]
    fn pinned_package_newline_cannot_emit_an_active_instruction() {
        const INJECTED: &str = "RUN echo pwned-via-package-name";
        let evil_name = format!("flask\n{INJECTED}");

        // The system-level branch (`# RUN pip install ...`) and the
        // medium-confidence venv branch (`#     && .../bin/pip install ...`)
        // share the helper, so both sites need covering.
        let system_pip = NonRpmItem {
            path: "/usr/lib/python3.9/site-packages".into(),
            name: "system-pip".into(),
            method: METHOD_PIP_DIST_INFO.into(),
            confidence: MEDIUM_CONFIDENCE.into(),
            disposition: Disposition::excluded(),
            packages: vec![LanguagePackage {
                name: evil_name.clone(),
                version: "2.3.3".into(),
                pinned: false,
            }],
            rpm_filtered: true,
            ..Default::default()
        };
        let venv = pip_venv_item(
            "/opt/app/venv",
            MEDIUM_CONFIDENCE,
            false,
            vec![(&evil_name, "2.3.3")],
        );

        for item in [system_pip, venv] {
            let method = item.method.clone();
            let snap = test_snap(vec![item], &["python3"]);
            let output = language_package_lines(&snap).join("\n");

            assert!(
                active_lines(&output).is_empty(),
                "{method}: a commented-out block must emit no active instruction: {output}"
            );
            assert!(
                output.contains(&format!(r"\n{INJECTED}")),
                "{method}: the newline must be escaped into the comment: {output}"
            );
        }
    }

    // ----------------------------------------------------------------
    // The value-span rewrite: Findings 2, 3, 5, 6 and 10.
    //
    // Every one was the same defect — right line, wrong span, because
    // the separator was located with a bare `find()` from the start of
    // the line instead of from the end of the key already matched. Each
    // fixture below is the adversarial form measured in the audit, with
    // the well-formed form kept as a control, because the suite that
    // shipped all five asserted only on well-formed input.
    // ----------------------------------------------------------------

    const CRED: &str = "s3cret";

    /// Finding 2. The key-value colon belongs to `publishConfig`, so a
    /// search for the line's first colon read `registry` as the value,
    /// found no `://` in it and returned the line untouched.
    #[test]
    fn json_member_value_is_found_after_its_own_key() {
        let cases = [
            // (label, input, must_still_contain)
            (
                "compact publishConfig",
                "{\"name\":\"app\",\"publishConfig\": { \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\" }}",
                "npm.corp.example.com",
            ),
            (
                "compact resolved",
                "    \"node_modules/x\": { \"resolved\": \"https://deploy:s3cret@npm.corp.example.com/x.tgz\" },",
                "x.tgz",
            ),
            (
                "own-line registry (control)",
                "  \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\"",
                "npm.corp.example.com",
            ),
        ];
        for (label, input, keep) in cases {
            let name = if input.contains("resolved") {
                "package-lock.json"
            } else {
                "package.json"
            };
            let out = scrub_manifest_auth(name, input);
            assert!(
                !out.content.contains(CRED),
                "{label}: credential survived: {}",
                out.content
            );
            assert!(
                out.content.contains("://REDACTED@"),
                "{label}: no redaction marker: {}",
                out.content
            );
            assert!(
                out.content.contains(keep),
                "{label}: host or path was destroyed: {}",
                out.content
            );
            assert!(
                out.unscrubbed.is_empty(),
                "{label}: located fine, must not report a miss"
            );
        }
    }

    /// Finding 3. `--index-url=URL` has no whitespace for `splitn` to
    /// find, and `-i URL` never matched the prefix test at all. Both are
    /// valid requirements-file syntax, confirmed against pip.
    #[test]
    fn pip_index_directives_scrub_in_every_valid_form() {
        let cases = [
            (
                "equals form",
                "--index-url=https://deploy:s3cret@pypi.corp.example.com/simple",
            ),
            (
                "short form",
                "-i https://deploy:s3cret@pypi.corp.example.com/simple",
            ),
            (
                "extra equals form",
                "--extra-index-url=https://deploy:s3cret@pypi.corp.example.com/simple",
            ),
            (
                "space form (control)",
                "--index-url https://deploy:s3cret@pypi.corp.example.com/simple",
            ),
        ];
        for (label, input) in cases {
            let out = scrub_manifest_auth("requirements.txt", input);
            assert!(
                !out.content.contains(CRED),
                "{label}: credential survived: {}",
                out.content
            );
            assert!(
                out.content.contains("pypi.corp.example.com"),
                "{label}: host was destroyed: {}",
                out.content
            );
            assert!(out.unscrubbed.is_empty(), "{label}: must not report a miss");
        }
    }

    /// Finding 5. The old loop tried `"` before `'` and broke on the
    /// first quote character anywhere on the line, so a double-quoted
    /// word in a trailing comment won over the single-quoted source URL.
    #[test]
    fn gemfile_source_takes_its_own_quoted_run() {
        let cases = [
            (
                "single-quoted source, double-quoted comment",
                "source 'https://deploy:s3cret@gems.corp.example.com' # see \"runbook\"",
            ),
            (
                "double-quoted source, single-quoted comment",
                "source \"https://deploy:s3cret@gems.corp.example.com\" # it's here",
            ),
            (
                "single-quoted source (control)",
                "source 'https://deploy:s3cret@gems.corp.example.com'",
            ),
        ];
        for (label, input) in cases {
            let out = scrub_manifest_auth("Gemfile", input);
            assert!(
                !out.content.contains(CRED),
                "{label}: credential survived: {}",
                out.content
            );
            assert!(
                out.content.contains("gems.corp.example.com"),
                "{label}: host was destroyed: {}",
                out.content
            );
        }
    }

    /// Finding 5, second half: the rebuild used `replace`, which
    /// rewrote every occurrence of the located text rather than the one
    /// occurrence it had located.
    #[test]
    fn gemfile_rewrites_only_the_span_it_located() {
        let input = "source 'https://deploy:s3cret@gems.example.com' # mirror of https://deploy:s3cret@gems.example.com";
        let out = scrub_manifest_auth("Gemfile", input);
        assert_eq!(
            out.content.matches("://REDACTED@").count(),
            1,
            "only the source argument is this scrubber's span: {}",
            out.content
        );
    }

    /// Finding 6. A single `find("://")` scrubbed the first URL on the
    /// line and left the second, and once the marker detector landed it
    /// did so while reporting success.
    #[test]
    fn gemfile_lock_scrubs_every_url_on_a_line() {
        let input =
            "  remote: https://deploy:s3cret@a.example.com/ https://deploy:s3cret@b.example.com/";
        let out = scrub_manifest_auth("Gemfile.lock", input);
        assert!(
            !out.content.contains(CRED),
            "both URLs must be scrubbed: {}",
            out.content
        );
        assert_eq!(
            out.content.matches("://REDACTED@").count(),
            2,
            "one marker per credentialed URL: {}",
            out.content
        );
        assert!(out.content.contains("a.example.com"));
        assert!(out.content.contains("b.example.com"));
    }

    /// Finding 10. RFC 3986 ends userinfo at the last `@` before the
    /// authority terminator, and pip reads it that way. Taking the first
    /// left the tail of a password containing an `@` in the file.
    #[test]
    fn url_userinfo_ends_at_the_last_at_in_the_authority() {
        let out = scrub_manifest_auth(
            "requirements.txt",
            "--index-url https://deploy:p@s3cret@pypi.corp.example.com/simple",
        );
        assert!(
            !out.content.contains(CRED),
            "the password tail after the first @ survived: {}",
            out.content
        );
        assert_eq!(
            out.content,
            "--index-url https://REDACTED@pypi.corp.example.com/simple"
        );
    }

    /// An `@` in a query string is not the end of userinfo, which is
    /// what makes searching backwards safe rather than differently
    /// wrong.
    #[test]
    fn an_at_in_the_query_string_is_not_userinfo() {
        let input = "--index-url https://pypi.corp.example.com/simple?contact=ops@example.com";
        let out = scrub_manifest_auth("requirements.txt", input);
        assert_eq!(out.content, input, "nothing here is a credential");
    }

    /// Every member, argument and URL a manifest line routes to a
    /// scrubber is scrubbed, not only the first: two `resolved` or
    /// `registry` members on a compact JSON line, two index directives,
    /// two URLs in one argument, two Gemfile sources, and comma-joined
    /// URLs in a Gemfile.lock.
    #[test]
    fn every_credential_on_a_manifest_line_is_scrubbed() {
        let cases = [
            (
                "package-lock.json",
                r#"{"packages":{"a":{"resolved":"https://u:first9@h/a"},"b":{"resolved":"https://v:second9@h/b"}}}"#,
            ),
            (
                "package.json",
                r#"{"publishConfig":{"registry":"https://u:first9@h/"},"x":{"registry":"https://v:second9@h/"}}"#,
            ),
            (
                "requirements.txt",
                "--index-url https://u:first9@h1/simple --extra-index-url https://v:second9@h2/simple",
            ),
            (
                "requirements.txt",
                "-i https://u:first9@h1/simple,https://v:second9@h2/simple",
            ),
            (
                "Gemfile",
                r#"source "https://u:first9@h1"; source 'https://v:second9@h2'"#,
            ),
            (
                "Gemfile",
                r#"gem "x", source: "https://u:first9@h1"; gem "y", source: "https://v:second9@h2""#,
            ),
            (
                "Gemfile.lock",
                "  remote: https://u:first9@h/a,https://v:second9@h/b",
            ),
        ];
        for (name, input) in cases {
            let out = scrub_manifest_auth(name, input);
            for secret in ["first9", "second9"] {
                assert!(
                    !out.content.contains(secret),
                    "{name}: {secret} survives: {}",
                    out.content
                );
            }
            assert_eq!(
                out.content.matches("://REDACTED@").count(),
                2,
                "{name}: {}",
                out.content
            );
            assert!(out.unscrubbed.is_empty(), "{name}: {:?}", out.unscrubbed);
        }
    }

    /// A JSON string value ends at its closing quote, not at an escaped
    /// quote inside it, so a credential after `\"` is still scrubbed.
    #[test]
    fn a_json_value_runs_past_an_escaped_quote() {
        let input = r#"{"registry":"https://u:head\"tail9@host/"}"#;
        let out = scrub_manifest_auth("package.json", input);
        assert_eq!(out.content, r#"{"registry":"https://REDACTED@host/"}"#);
        assert!(out.unscrubbed.is_empty());
    }

    /// A quoted Gemfile source ends at its closing quote, not at an
    /// escaped quote inside it.
    #[test]
    fn a_gemfile_source_runs_past_an_escaped_quote() {
        let input = r#"source "https://u:head\"tail9@gems.example.com""#;
        let out = scrub_manifest_auth("Gemfile", input);
        assert_eq!(out.content, r#"source "https://REDACTED@gems.example.com""#);
        assert!(out.unscrubbed.is_empty());
    }

    /// A quoted value its line never closes is not located, and is still
    /// reported, but the URLs on the line lose their credentials anyway:
    /// emitting the line as given shipped a password the scrubber had
    /// removed before quoted runs read escapes. Valid escaped quotes are
    /// in the two tests above.
    #[test]
    fn an_unterminated_quoted_value_still_loses_its_credential() {
        let cases = [
            (
                "Gemfile",
                r#"source "https://u:regressionpw8812@host/\""#,
                r#"source "https://REDACTED@host/\""#,
                GEMFILE_SOURCE_KEY,
            ),
            (
                "package.json",
                r#"{"registry":"https://u:regressionpw8812@host/\"}"#,
                r#"{"registry":"https://REDACTED@host/\"}"#,
                JSON_REGISTRY_KEY,
            ),
            (
                "package-lock.json",
                r#"{"resolved":"https://u:regressionpw8812@host/x.tgz"#,
                r#"{"resolved":"https://REDACTED@host/x.tgz"#,
                JSON_RESOLVED_KEY,
            ),
        ];
        for (filename, input, want, key) in cases {
            let out = scrub_manifest_auth(filename, input);
            assert_eq!(out.content, want, "{filename}");
            assert_eq!(out.unscrubbed.len(), 1, "{filename}: {:?}", out.unscrubbed);
            assert_eq!(out.unscrubbed[0].key, key, "{filename}");
        }
    }

    /// A located member is scrubbed even when another member on its line
    /// cannot be located, and that one is still reported.
    #[test]
    fn a_miss_does_not_keep_a_located_credential() {
        let input = r#"{"resolved": 1, "x": {"resolved": "https://u:found9@h/x"}}"#;
        let out = scrub_manifest_auth("package-lock.json", input);
        assert!(!out.content.contains("found9"), "{}", out.content);
        assert_eq!(out.unscrubbed.len(), 1);
        assert_eq!(out.unscrubbed[0].key, JSON_RESOLVED_KEY);
    }

    /// The scrubber must say so when it cannot find the value it was
    /// routed to rewrite. Silence is what let four separate misses ship
    /// under a `FullyRedacted` label with `Secrets redacted | 0`.
    #[test]
    fn a_scrubber_that_cannot_locate_its_value_reports_it() {
        let cases = [
            // (label, filename, line, expected key)
            (
                "registry key with no colon after it",
                "package.json",
                "  \"registry\" \"https://deploy:s3cret@npm.corp.example.com/\"",
                "\"registry\"",
            ),
            (
                "resolved value is not a quoted run",
                "package-lock.json",
                "  \"resolved\": https://deploy:s3cret@npm.corp.example.com/x.tgz,",
                "\"resolved\"",
            ),
            (
                "index directive with no argument",
                "requirements.txt",
                "--index-url",
                "--index-url",
            ),
            (
                "gemfile source with an unquoted argument",
                "Gemfile",
                "source https://deploy:s3cret@gems.corp.example.com",
                "source",
            ),
        ];
        for (label, filename, line, key) in cases {
            let out = scrub_manifest_auth(filename, line);
            assert_eq!(
                out.unscrubbed.len(),
                1,
                "{label}: expected exactly one reported miss, got {:?}",
                out.unscrubbed
            );
            assert_eq!(out.unscrubbed[0].key, key, "{label}: wrong key reported");
            assert_eq!(out.unscrubbed[0].line, 1, "{label}: wrong line reported");
            assert!(
                !out.unscrubbed[0].key.contains(CRED),
                "{label}: the report must not carry the credential it failed to strip"
            );
            assert!(
                !out.content.contains(CRED),
                "{label}: a URL on the line still ships its credential: {}",
                out.content
            );
        }
    }

    /// A line nothing routed to a scrubber is not a miss, and neither is
    /// a line whose value was located and simply had no credential in
    /// it. Without this the signal would fire on every ordinary
    /// manifest and mean nothing.
    #[test]
    fn located_or_unrouted_lines_are_never_reported_as_misses() {
        let cases = [
            (
                "requirements.txt",
                "--index-url https://pypi.org/simple\nflask==3.0.0\n",
            ),
            ("requirements.txt", "flask==3.0.0\n"),
            (
                "package.json",
                "{\n  \"registry\": \"https://registry.npmjs.org/\"\n}\n",
            ),
            ("package.json", "{\n  \"name\": \"app\"\n}\n"),
            ("Gemfile", "source 'https://rubygems.org'\ngem 'rails'\n"),
            ("Gemfile", "sources = ['https://rubygems.org']\n"),
            (
                "Gemfile.lock",
                "GEM\n  remote: https://rubygems.org/\n  specs:\n",
            ),
        ];
        for (filename, content) in cases {
            let out = scrub_manifest_auth(filename, content);
            assert!(
                out.unscrubbed.is_empty(),
                "{filename}: false miss on {content:?}: {:?}",
                out.unscrubbed
            );
            assert_eq!(
                out.content, content,
                "{filename}: credential-free content must come back byte-identical"
            );
        }
    }
}
