//! Variant operations applied during snapshot projection.
//!
//! These functions mutate a cloned `InspectionSnapshot` in place as part of
//! the `project_snapshot()` replay loop. They handle SelectVariant,
//! EditVariant, and DiscardVariant ops for Config, DropIn, Quadlet, and
//! Compose items. Compose items only support SelectVariant (no Edit/Discard,
//! since their images are parsed at scan time), and so do
//! the two value rows, the default target and the tuned profile, which
//! have no content at all. A kernel argument row takes `SelectVariant` on
//! a fleet, its values the hosts', and `EditVariant` and `DiscardVariant`
//! on either kind, its one typed value seeded from the opened snapshot
//! (kernel argument rows spec § 4.6, § 6.1).
//!
//! The `user_variants` map tracks user-created content (from EditVariant)
//! so that DiscardVariant can distinguish user-created from host-sourced
//! variants. It is built up during the projection replay and is NOT
//! persisted -- it is derived state.
use inspectah_core::types::Disposition;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use inspectah_core::cmdline::{
    KERNEL_LATIN1_SPACE, canonical_spelling, kernel_args, kernel_name_eq,
};
use inspectah_core::redaction::holds_redaction_token;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ComposeFile, QuadletUnit};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::destination::has_line_break_or_control;
use inspectah_core::types::kernelboot::{
    ArgumentSelection, ArgumentTally, ArgumentValue, argument_text, value_writable,
};
use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem};
use inspectah_core::types::rpm::{RepoFile, RpmSection};
use inspectah_core::types::units::SystemdDropIn;

use crate::types::{ContentHash, ItemId, KernelArgumentRefusal, RefineError};

/// Tracks user-created variants and discarded variant hashes during projection.
///
/// Every map and set is ordered. Materialization appends edited variants
/// in the order it walks these maps, and the no-op rules compare two
/// replays of one timeline, each with a fresh state: a hash map's random
/// iteration order would place the same edits differently in each, so
/// identical projections would compare unequal, and the order would
/// change from one export to the next.
#[derive(Debug, Default)]
pub struct VariantProjectionState {
    /// user_variants[path][content_hash] = content_string
    pub user_variants: BTreeMap<String, BTreeMap<ContentHash, String>>,
    /// discarded[path] = set of discarded content hashes
    pub discarded: BTreeMap<String, BTreeSet<ContentHash>>,
    /// selected[path] = content hash of the selected variant (if overridden)
    pub selected: BTreeMap<String, ContentHash>,
    /// selected_language_env[identity] = content hash of the selected
    /// language environment. Keyed by the environment's merge identity
    /// (ecosystem plus path, see `language_env_identity`), not by path:
    /// an npm and a gem environment in one directory are separate items
    /// with independent selections.
    pub selected_language_env: BTreeMap<String, ContentHash>,
    /// language_env_include[(ecosystem, path)] = the language environment's
    /// include, as the last `SetInclude` or `SelectVariant` on it left it.
    /// Applied after replay to one variant only
    /// (`materialize_language_env_variants`).
    pub language_env_include: BTreeMap<(String, String), bool>,
    /// The language environments a `SelectVariant` named, as
    /// `(ecosystem, path)`. A selection keeps the environment's include
    /// (spec § 6.2); materialization gives that include to the selected
    /// variant and marks the path edited when the selection moved it.
    pub language_env_selected: BTreeSet<(String, String)>,
    /// The paths an op moved off a variant an earlier op had made them
    /// ship: a selection or an edit replacing an earlier one, or a
    /// discard of the selected edit. Materialization marks them `edited`
    /// even when a later op returns the path to the variant it started
    /// with (A, then B, then A): the mark records that the operator
    /// changed what the path ships (spec § 6.2), which comparing only the
    /// first and last selection cannot see.
    pub reselected: BTreeSet<String>,
    /// [`Self::reselected`] for language environments, as
    /// `(ecosystem, path)`.
    pub language_env_reselected: BTreeSet<(String, String)>,
    /// selected_repo_file[path] = content hash of the selected repo-file
    /// variant. Kept apart from `selected`: a `.repo` file is also a config
    /// row at the same path, and a repo-file selection must not reselect
    /// the config variants there. The projection applies each selection
    /// as it is replayed ([`select_repo_file`]), since later repo ops read
    /// the sections the selected version defines; this map is what the
    /// session builds its current repo index from.
    pub selected_repo_file: BTreeMap<String, ContentHash>,
    /// edit_origins[path][edited] = the host variant whose ownership and
    /// mode the `edited` variant ships ([`ship_variant_ownership`],
    /// decision 59). Resolved when the edit is replayed: the variant it was
    /// made from (its `based_on`, or the variant then selected), or, when
    /// that is itself an edit, that edit's origin. Fixed at that point, so
    /// a later edit that recreates a discarded ancestor never changes a
    /// surviving descendant's origin.
    pub edit_origins: BTreeMap<String, BTreeMap<ContentHash, ContentHash>>,
    /// The default target value selected on a fleet, by the hash of its
    /// stored value ([`value_option_hash`]), when an op selected one (spec
    /// § 9.2, decision 40). Materialization writes the whole selected
    /// `TargetUnit` into `default_target.target`.
    pub selected_default_target: Option<ContentHash>,
    /// The active tuned profile selected on a fleet, by the hash of its
    /// name, when an op selected one. Materialization writes it into
    /// `kernel_boot.tuned_active`.
    pub selected_tuned: Option<ContentHash>,
    /// Whether an op replaced an earlier op's different default target
    /// selection: the row stays `edited` even when a later op selects the
    /// value it opened with ([`Self::reselected`] for the value row).
    pub default_target_reselected: bool,
    /// [`Self::default_target_reselected`] for the tuned profile row.
    pub tuned_reselected: bool,
    /// Each kernel argument row an op reached, by its name with every `-`
    /// read as `_` (kernel argument rows spec § 4.1, § 6.1).
    pub kernel_arguments: BTreeMap<String, KernelArgumentState>,
}

/// One kernel argument row's projection state.
#[derive(Debug, Default, Clone)]
pub struct KernelArgumentState {
    /// The selected value's [`value_option_hash`], when an op selected one
    /// or the opened snapshot selects a typed value.
    pub selected: Option<ContentHash>,
    /// The row's typed value, which no host holds. A row holds at most
    /// one, and only as its selection (§ 4.6).
    pub typed: Option<ArgumentValue>,
    /// Whether an op replaced an earlier op's different selection
    /// ([`VariantProjectionState::tuned_reselected`] for an argument row).
    pub reselected: bool,
}

impl KernelArgumentState {
    /// Make `hash` the row's selection, noting a replaced different one.
    fn select(&mut self, hash: ContentHash) {
        let previous = self.selected.replace(hash.clone());
        self.reselected |= previous.is_some_and(|p| p != hash);
    }
}

/// The projection state an opened snapshot starts from (§ 4.6): each
/// kernel argument row whose selection is typed holds that value as its
/// typed value, selected. Every replay starts here, so a typed value in a
/// reopened export is validated, replaced, discarded, undone and redone
/// as one typed in the session.
pub fn seeded_state(snap: &InspectionSnapshot) -> VariantProjectionState {
    let mut state = VariantProjectionState::default();
    for row in snap.kernel_boot.iter().flat_map(|k| &k.argument_tallies) {
        if let ArgumentSelection::Typed(value) = &row.selected {
            state.kernel_arguments.insert(
                kernel_argument_key(&row.name),
                KernelArgumentState {
                    selected: Some(value_option_hash(value)),
                    typed: Some(value.clone()),
                    reselected: false,
                },
            );
        }
    }
    state
}

/// The value an edit's `content` types: each argument's value in order,
/// `None` for a bare flag.
fn typed_value(content: &str) -> ArgumentValue {
    kernel_args(content)
        .iter()
        .map(|arg| arg.value().map(str::to_string))
        .collect()
}

/// The checks of § 4.6 after the credential refusal, in order, on an
/// `EditVariant` of the kernel argument row `name`. The first that fails
/// refuses the edit with its key.
pub fn validate_kernel_argument_edit(
    snap: &InspectionSnapshot,
    item_id: &ItemId,
    name: &str,
    content: &str,
) -> Result<(), RefineError> {
    let Some(row) = kernel_argument(snap, name) else {
        return Err(RefineError::UnknownTarget(format!(
            "kernel argument {name}"
        )));
    };
    let refuse = |refusal| {
        Err(RefineError::KernelArgumentRefused {
            item_id: item_id.clone(),
            refusal: Box::new(refusal),
        })
    };
    // Checked on the input: parsing reads a tab or a line break as a
    // separator, and closes a quote the line leaves open.
    if has_line_break_or_control(content) || content.bytes().any(|b| b == KERNEL_LATIN1_SPACE) {
        return refuse(KernelArgumentRefusal::ControlCharacter);
    }
    if content.bytes().filter(|&b| b == b'"').count() % 2 == 1 {
        return refuse(KernelArgumentRefusal::UnclosedQuote);
    }
    let args = kernel_args(content);
    if args.is_empty() || args.iter().any(|a| !kernel_name_eq(a.name(), &row.name)) {
        return refuse(KernelArgumentRefusal::NamesDiffer {
            name: row.name.clone(),
        });
    }
    // The name too: the kargs.d plan owes a row whose name holds one
    // whole, so a value typed for it would never ship.
    if holds_redaction_token(row.name.bytes())
        || args.iter().any(|a| {
            holds_redaction_token(a.name().bytes())
                || a.value().is_some_and(|v| holds_redaction_token(v.bytes()))
        })
    {
        return refuse(KernelArgumentRefusal::RedactionPlaceholder);
    }
    let value = typed_value(content);
    let Some(spellings) = value
        .iter()
        .map(|occurrence| canonical_spelling(&row.name, occurrence.as_deref()))
        .collect::<Option<Vec<String>>>()
    else {
        return refuse(KernelArgumentRefusal::NotWrittenAsTyped);
    };
    let line = spellings.join(" ");
    let back = kernel_args(&line);
    let reads_back = back.len() == value.len()
        && back
            .iter()
            .zip(&value)
            .all(|(arg, v)| kernel_name_eq(arg.name(), &row.name) && arg.value() == v.as_deref());
    if !reads_back {
        return refuse(KernelArgumentRefusal::NotWrittenAsTyped);
    }
    Ok(())
}

/// Validate a `DiscardVariant` on the kernel argument row `name` (§ 4.6):
/// it names the row's typed value, or it is refused, with 400 for a
/// host's value and 422 for any other hash. On a row `projected` leaves
/// included, a discard to a default with no canonical spelling is
/// `kernel_argument_discard_unwritable`.
pub fn validate_kernel_argument_discard(
    snap: &InspectionSnapshot,
    projected: &InspectionSnapshot,
    state: &VariantProjectionState,
    item_id: &ItemId,
    name: &str,
    variant: &ContentHash,
) -> Result<(), RefineError> {
    let Some(row) = kernel_argument(snap, name) else {
        return Err(RefineError::UnknownTarget(format!(
            "kernel argument {name}"
        )));
    };
    let typed = state
        .kernel_arguments
        .get(&kernel_argument_key(&row.name))
        .and_then(|s| s.typed.as_ref());
    if typed.is_some_and(|t| value_option_hash(t) == *variant) {
        let default = &row.values[0].value;
        let included =
            kernel_argument(projected, name).is_some_and(|r| r.disposition.is_included());
        if included && !value_writable(&row.name, default) {
            return Err(RefineError::KernelArgumentRefused {
                item_id: item_id.clone(),
                refusal: Box::new(KernelArgumentRefusal::DiscardUnwritable {
                    name: row.name.clone(),
                    value: argument_text(&row.name, default),
                }),
            });
        }
        return Ok(());
    }
    if row
        .values
        .iter()
        .any(|v| value_option_hash(&v.value) == *variant)
    {
        return Err(RefineError::BadRequest(format!(
            "cannot discard a host's value of kernel argument {}",
            row.name
        )));
    }
    Err(RefineError::UnknownTarget(format!(
        "value hash {} is not the typed value of {item_id:?}",
        variant.as_str()
    )))
}

/// A kernel argument row's state key: its name with every `-` read as
/// `_`, so names `kernel_name_eq` treats as one share one state.
fn kernel_argument_key(name: &str) -> String {
    name.replace('-', "_")
}

/// The kernel argument row `name` names, matched with `kernel_name_eq`.
pub fn kernel_argument<'a>(snap: &'a InspectionSnapshot, name: &str) -> Option<&'a ArgumentTally> {
    snap.kernel_boot
        .as_ref()?
        .argument_tallies
        .iter()
        .find(|t| kernel_name_eq(&t.name, name))
}

/// [`kernel_argument`], for writing.
pub fn kernel_argument_mut<'a>(
    snap: &'a mut InspectionSnapshot,
    name: &str,
) -> Option<&'a mut ArgumentTally> {
    snap.kernel_boot
        .as_mut()?
        .argument_tallies
        .iter_mut()
        .find(|t| kernel_name_eq(&t.name, name))
}

/// A value option's hash: the SHA-256 of the JSON serialization of the
/// stored value (spec § 9.2), the hash the merge ranks values by. For a
/// default target that is the whole `TargetUnit`, its fragment included;
/// for a tuned profile, its name.
pub fn value_option_hash<T: serde::Serialize>(value: &T) -> ContentHash {
    inspectah_core::types::hash::value_hash(value).expect(
        "a stored value is a target unit or a profile name: plain data with string keys, \
         which serde_json always serializes",
    )
}

/// The hashes of the values a fleet's value row lists, for the two value
/// rows (`DefaultTarget`, `TunedSelection`); `None` on a snapshot that
/// lists none, as a single host's, and for every other kind.
fn listed_value_hashes(snap: &InspectionSnapshot, item_id: &ItemId) -> Option<Vec<ContentHash>> {
    match item_id {
        ItemId::DefaultTarget => snap
            .units
            .as_ref()?
            .default_target
            .as_ref()?
            .values
            .as_ref()
            .map(|values| values.iter().map(|v| value_option_hash(&v.value)).collect()),
        ItemId::TunedSelection => snap
            .kernel_boot
            .as_ref()?
            .tuned_values
            .as_ref()
            .map(|values| values.iter().map(|v| value_option_hash(&v.value)).collect()),
        _ => None,
    }
}

/// Validate a `SelectVariant` on a value row (spec § 9.2): on a snapshot
/// whose row lists values the target is the hash of one of them, or the
/// op is refused as an unknown target (422); on one that lists none, a
/// single host's, the op is refused as a request the row does not
/// accept (400).
fn validate_value_select(
    snap: &InspectionSnapshot,
    item_id: &ItemId,
    target: &ContentHash,
) -> Result<(), RefineError> {
    let Some(hashes) = listed_value_hashes(snap, item_id) else {
        return Err(RefineError::BadRequest(format!(
            "SelectVariant on {item_id:?} needs a fleet that lists its values"
        )));
    };
    if !hashes.contains(target) {
        return Err(RefineError::UnknownTarget(format!(
            "value hash {} is not a value the hosts hold for {item_id:?}",
            target.as_str()
        )));
    }
    Ok(())
}

/// Validate a `SelectVariant` on a kernel argument row (kernel argument
/// rows spec § 6.1): on a single host it is refused as on the other value
/// rows with no value list (400); in a fleet the target is a host's value
/// or the row's typed value, an unknown name or hash is an unknown target
/// (422), and a value with no canonical spelling is
/// `kernel_argument_value_unwritable`.
fn validate_kernel_argument_select(
    snap: &InspectionSnapshot,
    state: &VariantProjectionState,
    item_id: &ItemId,
    name: &str,
    target: &ContentHash,
) -> Result<(), RefineError> {
    let Some(row) = kernel_argument(snap, name) else {
        return Err(RefineError::UnknownTarget(format!(
            "kernel argument {name}"
        )));
    };
    if snap.aggregate_meta.is_none() {
        return Err(RefineError::BadRequest(format!(
            "SelectVariant on {item_id:?} needs a fleet that lists its values"
        )));
    }
    let typed = state
        .kernel_arguments
        .get(&kernel_argument_key(&row.name))
        .and_then(|s| s.typed.as_ref())
        .filter(|t| value_option_hash(*t) == *target);
    let Some(value) = typed.or_else(|| {
        row.values
            .iter()
            .map(|v| &v.value)
            .find(|v| value_option_hash(*v) == *target)
    }) else {
        return Err(RefineError::UnknownTarget(format!(
            "value hash {} is not a value the hosts hold for {item_id:?}",
            target.as_str()
        )));
    };
    if !value_writable(&row.name, value) {
        return Err(RefineError::KernelArgumentRefused {
            item_id: item_id.clone(),
            refusal: Box::new(KernelArgumentRefusal::ValueUnwritable),
        });
    }
    Ok(())
}

/// Write each kernel argument row's selection (kernel argument rows spec
/// § 6.1), `Typed` for its typed value and `Observed` for a host's: a
/// selection keeps the row's include and reason, and sets
/// `edited` when it changes the value the row opened with, or an earlier
/// selection did. On a fleet, `cmdline` is then the kargs.d entries
/// joined by spaces, as the fleet pass writes it; a single host keeps its
/// line.
fn materialize_kernel_arguments(snap: &mut InspectionSnapshot, state: &VariantProjectionState) {
    let fleet = snap.aggregate_meta.is_some();
    let Some(kernel) = snap.kernel_boot.as_mut() else {
        return;
    };
    for row in &mut kernel.argument_tallies {
        let Some(row_state) = state.kernel_arguments.get(&kernel_argument_key(&row.name)) else {
            continue;
        };
        let Some(hash) = &row_state.selected else {
            continue;
        };
        let selected = match &row_state.typed {
            Some(typed) if value_option_hash(typed) == *hash => {
                ArgumentSelection::Typed(typed.clone())
            }
            _ => match row
                .values
                .iter()
                .find(|v| value_option_hash(&v.value) == *hash)
            {
                Some(entry) => ArgumentSelection::Observed(entry.value.clone()),
                None => continue,
            },
        };
        if value_option_hash(row.selected.value()) != *hash || row_state.reselected {
            row.disposition = row.disposition.with_edit(row.disposition.is_included());
        }
        row.selected = selected;
    }
    if fleet {
        kernel.cmdline = inspectah_pipeline::render::configtree::kargs_plan(kernel)
            .written
            .join(" ");
    }
}

/// Write each selected value into the field the render reads (spec
/// § 9.2): the whole selected `TargetUnit` into `default_target.target`,
/// the selected profile into `kernel_boot.tuned_active`. A selection keeps
/// the row's include and reason (§ 6.2's one disposition per path), so a
/// selection on an excluded row ships nothing. It sets `edited` when it
/// changed the value the row ships, or an earlier selection did
/// (`default_target_reselected`, `tuned_reselected`), as on every variant
/// kind; selecting the value the row opened with, and nothing else,
/// leaves it unedited.
fn materialize_value_selections(snap: &mut InspectionSnapshot, state: &VariantProjectionState) {
    if let Some(hash) = &state.selected_default_target
        && let Some(target) = snap
            .units
            .as_mut()
            .and_then(|units| units.default_target.as_mut())
        && let Some(value) = target
            .values
            .iter()
            .flatten()
            .find(|v| value_option_hash(&v.value) == *hash)
            .map(|v| v.value.clone())
    {
        if value_option_hash(&target.target) != *hash || state.default_target_reselected {
            target.disposition = target
                .disposition
                .with_edit(target.disposition.is_included());
        }
        target.target = value;
    }
    if let Some(hash) = &state.selected_tuned
        && let Some(kernel) = snap.kernel_boot.as_mut()
        && let Some(value) = kernel
            .tuned_values
            .iter()
            .flatten()
            .find(|v| value_option_hash(&v.value) == *hash)
            .map(|v| v.value.clone())
    {
        if value_option_hash(&kernel.tuned_active) != *hash || state.tuned_reselected {
            kernel.tuned_disposition = kernel
                .tuned_disposition
                .with_edit(kernel.tuned_disposition.is_included());
        }
        kernel.tuned_active = value;
    }
}

/// Whether `item` is the language environment a `LanguageEnv` or
/// `LanguagePackage` target names. The ecosystem is the one the merge
/// groups the hosts' entries by, the views key their rows by and the
/// renderer installs with ([`NonRpmItem::language_ecosystem`]).
pub fn is_language_env_at(item: &NonRpmItem, ecosystem: &str, path: &str) -> bool {
    item.path == path && item.language_ecosystem() == Some(ecosystem)
}

/// Whether `pkg` is the package a `LanguagePackage` target names: its name
/// and its version, since one environment can hold two versions of a name.
pub fn is_language_package(pkg: &LanguagePackage, name: &str, version: &str) -> bool {
    pkg.name == name && pkg.version == version
}

/// The identity of a language environment: its ecosystem plus its path,
/// spelled as the aggregate merge spells it
/// (`AggregateMergeable::identity_key` for a `NonRpmItem`).
fn language_env_identity(ecosystem: &str, path: &str) -> String {
    format!("{ecosystem}:{path}")
}

/// Extract the path from an ItemId for variant-capable item kinds.
///
/// Returns the path for Config, DropIn, Quadlet, Compose, LanguageEnv,
/// UnmanagedFile and RepoFile items. Other item kinds do not participate
/// in variant operations.
pub fn item_path(item_id: &ItemId) -> Option<&str> {
    match item_id {
        ItemId::Config { path } => Some(path.as_str()),
        ItemId::DropIn { path } => Some(path.as_str()),
        ItemId::Quadlet { path } => Some(path.as_str()),
        ItemId::Compose { path } => Some(path.as_str()),
        ItemId::LanguageEnv { path, .. } => Some(path.as_str()),
        ItemId::UnmanagedFile { path } => Some(path.as_str()),
        ItemId::RepoFile { path } => Some(path.as_str()),
        _ => None,
    }
}

/// Apply a SelectVariant op to the projection state.
///
/// Records which variant hash should be Selected for the given path, or,
/// for a language environment, for its ecosystem at that path. A
/// selection keeps the path's include (spec § 6.2): selecting a variant
/// of an excluded language environment ships nothing.
pub fn apply_select(state: &mut VariantProjectionState, item_id: &ItemId, target: &ContentHash) {
    if let ItemId::DefaultTarget = item_id {
        let previous = state.selected_default_target.replace(target.clone());
        state.default_target_reselected |= previous.is_some_and(|p| p != *target);
    } else if let ItemId::TunedSelection = item_id {
        let previous = state.selected_tuned.replace(target.clone());
        state.tuned_reselected |= previous.is_some_and(|p| p != *target);
    } else if let ItemId::KernelArgument { name } = item_id {
        // Selecting a host's value drops the typed value; undo replays
        // the ops without this one, which brings it back.
        let row = state
            .kernel_arguments
            .entry(kernel_argument_key(name))
            .or_default();
        if row
            .typed
            .as_ref()
            .is_some_and(|t| value_option_hash(t) != *target)
        {
            row.typed = None;
        }
        row.select(target.clone());
    } else if let ItemId::LanguageEnv { ecosystem, path } = item_id {
        let identity = language_env_identity(ecosystem, path);
        let key = (ecosystem.clone(), path.clone());
        let previous = state.selected_language_env.insert(identity, target.clone());
        if previous.is_some_and(|previous| previous != *target) {
            state.language_env_reselected.insert(key.clone());
        }
        state.language_env_selected.insert(key);
    } else if let ItemId::RepoFile { path } = item_id {
        state
            .selected_repo_file
            .insert(path.clone(), target.clone());
    } else if let Some(path) = item_path(item_id) {
        select_path(state, path, target.clone());
    }
}

/// Make `target` the variant `path` ships, noting in
/// [`VariantProjectionState::reselected`] when that replaces a different
/// variant an earlier op selected. A path no op has selected yet needs no
/// note: what it shipped then is the snapshot's, and materialization
/// compares against that.
fn select_path(state: &mut VariantProjectionState, path: &str, target: ContentHash) {
    let previous = state.selected.insert(path.to_string(), target.clone());
    if previous.is_some_and(|previous| previous != target) {
        state.reselected.insert(path.to_string());
    }
}

/// Record a `SetInclude` on a language environment, so materialization
/// can give that include to one variant after replay.
pub fn apply_language_env_include(
    state: &mut VariantProjectionState,
    ecosystem: &str,
    path: &str,
    include: bool,
) {
    state
        .language_env_include
        .insert((ecosystem.to_string(), path.to_string()), include);
}

/// Apply an EditVariant op to the projection state.
///
/// If the content hash matches an existing variant (host-sourced or
/// previously user-created), this converges by selecting it instead of
/// creating a duplicate. Otherwise, adds a new user variant and selects it,
/// recording the variant it was made from: `based_on`, or the variant
/// selected before the edit.
pub fn apply_edit(
    state: &mut VariantProjectionState,
    item_id: &ItemId,
    content: &str,
    based_on: Option<&ContentHash>,
    snap: &InspectionSnapshot,
) {
    if let ItemId::KernelArgument { name } = item_id {
        apply_kernel_argument_edit(state, snap, name, content);
        return;
    }
    let Some(path) = item_path(item_id) else {
        return;
    };

    let new_hash = ContentHash::from_content(content.as_bytes());
    let source = based_on
        .cloned()
        .or_else(|| state.selected.get(path).cloned())
        .or_else(|| selected_host_variant(snap, item_id, path));

    // Check if this content already exists as a host-sourced variant.
    // Check the appropriate snapshot section based on the item kind.
    let existing_host = match item_id {
        ItemId::Config { .. } => snap
            .config
            .as_ref()
            .map(|c| {
                c.files.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == new_hash
                })
            })
            .unwrap_or(false),
        ItemId::DropIn { .. } => snap
            .units
            .as_ref()
            .map(|s| {
                s.drop_ins.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == new_hash
                })
            })
            .unwrap_or(false),
        ItemId::Quadlet { .. } => snap
            .containers
            .as_ref()
            .map(|c| {
                c.quadlet_units.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == new_hash
                })
            })
            .unwrap_or(false),
        // Compose: EditVariant is blocked at validation, so this branch
        // should never be reached. Return false for safety.
        _ => false,
    };

    // Check if it already exists as a user variant
    let existing_user = state
        .user_variants
        .get(path)
        .map(|m| m.contains_key(&new_hash))
        .unwrap_or(false);

    if existing_host || existing_user {
        // Convergence: select the existing variant instead of duplicating
        select_path(state, path, new_hash);
    } else {
        // New user variant: add to user_variants and select it
        state
            .user_variants
            .entry(path.to_string())
            .or_default()
            .insert(new_hash.clone(), content.to_string());
        // Remove from discarded if it was previously discarded
        if let Some(disc) = state.discarded.get_mut(path) {
            disc.remove(&new_hash);
        }
        if let Some(source) = source {
            let origins = state.edit_origins.entry(path.to_string()).or_default();
            let origin = origins.get(&source).cloned().unwrap_or(source);
            origins.insert(new_hash.clone(), origin);
        }
        select_path(state, path, new_hash);
    }
}

/// An `EditVariant` on the kernel argument row `name` (§ 4.6): a value a
/// host holds is selected and the row's typed value dropped, as an edit
/// converges on a host's config content; any other value becomes the
/// row's typed value, selected. `based_on` is not read: a discard always
/// returns the row to its default value.
fn apply_kernel_argument_edit(
    state: &mut VariantProjectionState,
    snap: &InspectionSnapshot,
    name: &str,
    content: &str,
) {
    let value = typed_value(content);
    let held =
        kernel_argument(snap, name).is_some_and(|row| row.values.iter().any(|v| v.value == value));
    let row = state
        .kernel_arguments
        .entry(kernel_argument_key(name))
        .or_default();
    let hash = value_option_hash(&value);
    row.typed = (!held).then_some(value);
    row.select(hash);
}

/// The content hash of the host variant the snapshot selects at `path`
/// for an editable kind: its `Selected` or `Only` row.
fn selected_host_variant(
    snap: &InspectionSnapshot,
    item_id: &ItemId,
    path: &str,
) -> Option<ContentHash> {
    let selected =
        |s: VariantSelection| matches!(s, VariantSelection::Selected | VariantSelection::Only);
    let content = match item_id {
        ItemId::Config { .. } => snap.config.as_ref().and_then(|c| {
            c.files
                .iter()
                .find(|e| e.path == path && selected(e.variant_selection))
                .map(|e| e.content.as_str())
        }),
        ItemId::DropIn { .. } => snap.units.as_ref().and_then(|u| {
            u.drop_ins
                .iter()
                .find(|e| e.path == path && selected(e.variant_selection))
                .map(|e| e.content.as_str())
        }),
        ItemId::Quadlet { .. } => snap.containers.as_ref().and_then(|c| {
            c.quadlet_units
                .iter()
                .find(|e| e.path == path && selected(e.variant_selection))
                .map(|e| e.content.as_str())
        }),
        _ => None,
    }?;
    Some(ContentHash::from_content(content.as_bytes()))
}

/// Make each path's selected variant's ownership and mode the ones the
/// export ships (spec § 6.10, decision 59), after
/// [`materialize_variants`]: an edited variant first takes the record of
/// its origin, the host variant resolved when the edit was replayed
/// (`edit_origins`), then every path with per-variant records ships its
/// selected variant's. Undo and redo replay the ops, so they reach the
/// same result.
pub fn ship_variant_ownership(snap: &mut InspectionSnapshot, state: &VariantProjectionState) {
    if let Some(ownership) = snap.ownership.as_mut() {
        for (path, origins) in &state.edit_origins {
            let Ok(dest) = Destination::new(path) else {
                continue;
            };
            for (edited, origin) in origins {
                ownership.inherit_variant(&dest, origin.as_str(), edited.as_str());
            }
        }
    }
    inspectah_core::aggregate::ownership::ship_selected_variants(snap);
}

/// Apply a DiscardVariant op to the projection state.
///
/// Only user-created variants can be discarded. Host-sourced variants
/// cannot be discarded (the caller should validate this before calling).
/// `snap` is the opened snapshot, which names a kernel argument row's
/// default value.
pub fn apply_discard(
    state: &mut VariantProjectionState,
    item_id: &ItemId,
    variant: &ContentHash,
    snap: &InspectionSnapshot,
) {
    // A kernel argument row's typed value goes, and the row selects its
    // default: the host's own value on a single host, the merge's winner
    // in a fleet, each the first value listed.
    if let ItemId::KernelArgument { name } = item_id {
        let default = kernel_argument(snap, name)
            .and_then(|row| row.values.first())
            .map(|v| value_option_hash(&v.value));
        let row = state
            .kernel_arguments
            .entry(kernel_argument_key(name))
            .or_default();
        row.typed = None;
        if let Some(default) = default {
            row.select(default);
        }
        return;
    }
    let Some(path) = item_path(item_id) else {
        return;
    };

    // Remove from user_variants
    if let Some(user_map) = state.user_variants.get_mut(path) {
        user_map.remove(variant);
    }

    // Record as discarded
    state
        .discarded
        .entry(path.to_string())
        .or_default()
        .insert(variant.clone());

    // If the discarded variant was the selected one, clear the selection
    // so that materialize_variants will apply fallback logic. The path
    // shipped that edit, so it stays edited.
    if state.selected.get(path) == Some(variant) {
        state.selected.remove(path);
        state.reselected.insert(path.to_string());
    }
}

/// Validate that a SelectVariant op targets a valid item and hash.
///
/// The target hash must match a config file entry in the snapshot or
/// a user variant in the projection state.
pub fn validate_select(
    snap: &InspectionSnapshot,
    state: &VariantProjectionState,
    item_id: &ItemId,
    target: &ContentHash,
) -> Result<(), RefineError> {
    if matches!(item_id, ItemId::DefaultTarget | ItemId::TunedSelection) {
        return validate_value_select(snap, item_id, target);
    }
    if let ItemId::KernelArgument { name } = item_id {
        return validate_kernel_argument_select(snap, state, item_id, name, target);
    }
    let Some(path) = item_path(item_id) else {
        return Err(RefineError::BadRequest(
            "SelectVariant only supported for Config/DropIn/Quadlet/Compose items".into(),
        ));
    };

    // Check path exists in the appropriate snapshot section
    let path_exists = match item_id {
        ItemId::Config { .. } => snap
            .config
            .as_ref()
            .map(|c| c.files.iter().any(|e| e.path == path))
            .unwrap_or(false),
        ItemId::DropIn { .. } => snap
            .units
            .as_ref()
            .map(|s| s.drop_ins.iter().any(|e| e.path == path))
            .unwrap_or(false),
        ItemId::Quadlet { .. } => snap
            .containers
            .as_ref()
            .map(|c| c.quadlet_units.iter().any(|e| e.path == path))
            .unwrap_or(false),
        ItemId::Compose { .. } => snap
            .containers
            .as_ref()
            .map(|c| c.compose_files.iter().any(|e| e.path == path))
            .unwrap_or(false),
        ItemId::LanguageEnv { ecosystem, .. } => snap
            .non_rpm_software
            .as_ref()
            .map(|nrs| {
                nrs.items
                    .iter()
                    .any(|e| is_language_env_at(e, ecosystem, path))
            })
            .unwrap_or(false),
        ItemId::UnmanagedFile { .. } => snap
            .unmanaged_files
            .as_ref()
            .map(|ufs| ufs.items.iter().any(|e| e.path == path))
            .unwrap_or(false),
        ItemId::RepoFile { .. } => snap
            .rpm
            .as_ref()
            .is_some_and(|rpm| rpm.repo_files.iter().any(|e| e.path == path)),
        _ => false,
    };
    if !path_exists {
        return Err(RefineError::UnknownTarget(path.to_string()));
    }

    // Check target hash exists (host-sourced or user-created)
    let hash_in_snap = match item_id {
        ItemId::Config { .. } => snap
            .config
            .as_ref()
            .map(|c| {
                c.files.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *target
                })
            })
            .unwrap_or(false),
        ItemId::DropIn { .. } => snap
            .units
            .as_ref()
            .map(|s| {
                s.drop_ins.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *target
                })
            })
            .unwrap_or(false),
        ItemId::Quadlet { .. } => snap
            .containers
            .as_ref()
            .map(|c| {
                c.quadlet_units.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *target
                })
            })
            .unwrap_or(false),
        ItemId::Compose { .. } => snap
            .containers
            .as_ref()
            .map(|c| {
                c.compose_files
                    .iter()
                    .any(|e| e.path == path && e.version_key() == *target)
            })
            .unwrap_or(false),
        ItemId::LanguageEnv { ecosystem, .. } => {
            // LanguageEnv variant key is computed from method+packages
            // (via AggregateMergeable::content_variant_key). We compare
            // the target hash against computed variant keys of the
            // environment's own ecosystem at this path.
            use inspectah_core::aggregate::merge::AggregateMergeable;
            snap.non_rpm_software
                .as_ref()
                .map(|nrs| {
                    nrs.items.iter().any(|e| {
                        is_language_env_at(e, ecosystem, path)
                            && e.content_variant_key()
                                .and_then(|k| ContentHash::new(k.into_owned()).ok())
                                .map(|h| h == *target)
                                .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        }
        ItemId::UnmanagedFile { .. } => {
            // UnmanagedFile variant key is the content_hash field, and only
            // an offered entry is a variant (spec § 6.2): a key whose bytes
            // no input held is refused like any key that is not an option.
            snap.unmanaged_files
                .as_ref()
                .map(|ufs| {
                    ufs.items.iter().any(|e| {
                        e.path == path
                            && e.is_offered()
                            && ContentHash::new(e.content_hash.clone())
                                .map(|h| h == *target)
                                .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        }
        ItemId::RepoFile { .. } => snap.rpm.as_ref().is_some_and(|rpm| {
            rpm.repo_files.iter().any(|e| {
                e.path == path && ContentHash::from_content(e.content.as_bytes()) == *target
            })
        }),
        _ => false,
    };

    // A repo file has no user variants or discards: the operator-written
    // and discarded hashes at a path are the content variants' (config,
    // drop-in, quadlet), which a `.repo` path shares as a config row. A
    // repo-file selection names only a recorded repo-file variant.
    let content_kind = !matches!(item_id, ItemId::RepoFile { .. });
    let hash_in_user = content_kind
        && state
            .user_variants
            .get(path)
            .is_some_and(|m| m.contains_key(target));

    // Also check it's not discarded
    let is_discarded = content_kind
        && state
            .discarded
            .get(path)
            .is_some_and(|d| d.contains(target));

    if (!hash_in_snap && !hash_in_user) || is_discarded {
        return Err(RefineError::UnknownTarget(format!(
            "version {} not found for path {}",
            target.as_str(),
            path
        )));
    }

    Ok(())
}

/// Validate that a DiscardVariant op targets a user-created variant.
///
/// Compose items cannot be edited, so none has a version to discard.
pub fn validate_discard(
    snap: &InspectionSnapshot,
    state: &VariantProjectionState,
    item_id: &ItemId,
    variant: &ContentHash,
) -> Result<(), RefineError> {
    // Compose items do not support DiscardVariant
    if matches!(item_id, ItemId::Compose { .. }) {
        return Err(RefineError::BadRequest(
            "A compose file cannot be edited in refine, so it has no edit to discard. To change \
             which version the export has, select another one."
                .into(),
        ));
    }
    // A repo file offers a choice and a diff, never an edit to discard.
    if matches!(item_id, ItemId::RepoFile { .. }) {
        return Err(RefineError::BadRequest(
            "DiscardVariant not supported for repo files".into(),
        ));
    }

    let Some(path) = item_path(item_id) else {
        return Err(RefineError::BadRequest(
            "DiscardVariant only supported for Config/DropIn/Quadlet items".into(),
        ));
    };

    // Check if it's a user-created variant
    let is_user = state
        .user_variants
        .get(path)
        .map(|m| m.contains_key(variant))
        .unwrap_or(false);

    if is_user {
        return Ok(());
    }

    // Check if it exists as a host-sourced variant in the appropriate section
    let is_host = match item_id {
        ItemId::Config { .. } => snap
            .config
            .as_ref()
            .map(|c| {
                c.files.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *variant
                })
            })
            .unwrap_or(false),
        ItemId::DropIn { .. } => snap
            .units
            .as_ref()
            .map(|s| {
                s.drop_ins.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *variant
                })
            })
            .unwrap_or(false),
        ItemId::Quadlet { .. } => snap
            .containers
            .as_ref()
            .map(|c| {
                c.quadlet_units.iter().any(|e| {
                    e.path == path && ContentHash::from_content(e.content.as_bytes()) == *variant
                })
            })
            .unwrap_or(false),
        _ => false,
    };

    if is_host {
        return Err(RefineError::BadRequest(format!(
            "cannot discard version {}, which a host has, for path {}",
            variant.as_str(),
            path
        )));
    }

    Err(RefineError::UnknownTarget(format!(
        "version {} not found for path {}",
        variant.as_str(),
        path
    )))
}

/// Materialize the projection state into the snapshot.
///
/// This is called after all ops have been replayed. It operates on
/// Config, DropIn, Quadlet, and Compose sections:
/// 1. Adds user-created variants as new entries (Config/DropIn/Quadlet only)
/// 2. Removes discarded variants (Config/DropIn/Quadlet only)
/// 3. Applies variant selection overrides
/// 4. Derives VariantSelection (Only when single, Selected/Alternative when multiple)
pub fn materialize_variants(snap: &mut InspectionSnapshot, state: &VariantProjectionState) {
    // --- The two value rows (no path, select-only) ---
    materialize_value_selections(snap, state);
    materialize_kernel_arguments(snap, state);

    // Collect all paths that have any variant state
    let mut affected_paths: HashSet<String> = HashSet::new();
    affected_paths.extend(state.user_variants.keys().cloned());
    affected_paths.extend(state.discarded.keys().cloned());
    affected_paths.extend(state.selected.keys().cloned());
    affected_paths.extend(compose_paths_decided_in_config(snap));

    if affected_paths.is_empty()
        && state.selected_language_env.is_empty()
        && state.language_env_include.is_empty()
    {
        return;
    }
    let before = PathSelections::of(snap, &affected_paths);

    // --- Config section ---
    materialize_config_variants(snap, state, &affected_paths);

    // --- DropIn section ---
    materialize_dropin_variants(snap, state, &affected_paths);

    // --- Quadlet section ---
    materialize_quadlet_variants(snap, state, &affected_paths);

    // --- Compose section (select-only, no user variants or discards) ---
    materialize_compose_variants(snap, state, &affected_paths);

    // --- LanguageEnv section (select-only, keyed by ecosystem plus path) ---
    materialize_language_env_variants(snap, state);

    // --- UnmanagedFile section (select-only) ---
    materialize_unmanaged_file_variants(snap, state, &affected_paths);

    // A selection or a content edit that changed what a path ships is an
    // operator's edit of the path (spec § 6.2).
    let after = PathSelections::of(snap, &affected_paths);
    mark_changed_selections_edited(snap, &before, &after, &state.reselected);
}

/// The content key of the entry each path ships, per variant-capable
/// section: the `Selected` entry where there is one, else the `Only` one.
/// `None` for a path with neither.
#[derive(Debug, PartialEq, Eq)]
struct PathSelections {
    config: HashMap<String, Option<String>>,
    drop_ins: HashMap<String, Option<String>>,
    quadlets: HashMap<String, Option<String>>,
    compose: HashMap<String, Option<String>>,
    unmanaged: HashMap<String, Option<String>>,
}

impl PathSelections {
    fn of(snap: &InspectionSnapshot, paths: &HashSet<String>) -> Self {
        fn of_rows<T: inspectah_core::aggregate::merge::AggregateMergeable>(
            rows: &[T],
            paths: &HashSet<String>,
            path_of: impl Fn(&T) -> &str,
            selection: impl Fn(&T) -> VariantSelection,
        ) -> HashMap<String, Option<String>> {
            paths
                .iter()
                .map(|path| {
                    let at_path = || rows.iter().filter(|r| path_of(r) == path);
                    let shipped = at_path()
                        .find(|r| selection(r) == VariantSelection::Selected)
                        .or_else(|| at_path().find(|r| selection(r) == VariantSelection::Only));
                    let key = shipped.and_then(|r| r.content_variant_key().map(|k| k.into_owned()));
                    (path.clone(), key)
                })
                .collect()
        }
        let empty: &[ConfigFileEntry] = &[];
        Self {
            config: of_rows(
                snap.config.as_ref().map_or(empty, |c| &c.files),
                paths,
                |e| &e.path,
                |e| e.variant_selection,
            ),
            drop_ins: of_rows(
                snap.units.as_ref().map_or(&[][..], |u| &u.drop_ins),
                paths,
                |e| &e.path,
                |e| e.variant_selection,
            ),
            quadlets: of_rows(
                snap.containers
                    .as_ref()
                    .map_or(&[][..], |c| &c.quadlet_units),
                paths,
                |e| &e.path,
                |e| e.variant_selection,
            ),
            compose: of_rows(
                snap.containers
                    .as_ref()
                    .map_or(&[][..], |c| &c.compose_files),
                paths,
                |e| &e.path,
                |e| e.variant_selection,
            ),
            unmanaged: of_rows(
                snap.unmanaged_files.as_ref().map_or(&[][..], |u| &u.items),
                paths,
                |e| &e.path,
                |e| e.variant_selection,
            ),
        }
    }
}

/// Mark every decided entry `edited` at each path whose shipped variant
/// differs between `before` and `after`, or that an op moved off an
/// earlier selection during replay (`reselected`), keeping its include
/// and reason; `carry_path_include` then hands the path's disposition to
/// the selected entry with `edited` kept. A config row another section
/// carries (`shadowed_by`) is that section's, and is left as it is.
fn mark_changed_selections_edited(
    snap: &mut InspectionSnapshot,
    before: &PathSelections,
    after: &PathSelections,
    reselected: &BTreeSet<String>,
) {
    fn mark<T>(
        rows: &mut [T],
        before: &HashMap<String, Option<String>>,
        after: &HashMap<String, Option<String>>,
        reselected: &BTreeSet<String>,
        path_of: impl Fn(&T) -> &str,
        disposition: impl Fn(&mut T) -> Option<&mut Disposition>,
    ) {
        let changed: HashSet<&str> = after
            .iter()
            .filter(|(path, key)| {
                before.get(*path) != Some(*key) || reselected.contains(path.as_str())
            })
            .map(|(path, _)| path.as_str())
            .collect();
        for row in rows.iter_mut() {
            if !changed.contains(path_of(row)) {
                continue;
            }
            if let Some(Disposition::Decided { edited, .. }) = disposition(row) {
                *edited = true;
            }
        }
    }
    if let Some(config) = snap.config.as_mut() {
        mark(
            &mut config.files,
            &before.config,
            &after.config,
            reselected,
            |e| &e.path,
            |e| e.shadowed_by.is_none().then_some(&mut e.disposition),
        );
    }
    if let Some(units) = snap.units.as_mut() {
        mark(
            &mut units.drop_ins,
            &before.drop_ins,
            &after.drop_ins,
            reselected,
            |e| &e.path,
            |e| Some(&mut e.disposition),
        );
    }
    if let Some(containers) = snap.containers.as_mut() {
        mark(
            &mut containers.quadlet_units,
            &before.quadlets,
            &after.quadlets,
            reselected,
            |e| &e.path,
            |e| Some(&mut e.disposition),
        );
        mark(
            &mut containers.compose_files,
            &before.compose,
            &after.compose,
            reselected,
            |e| &e.path,
            |e| Some(&mut e.disposition),
        );
    }
    if let Some(unmanaged) = snap.unmanaged_files.as_mut() {
        mark(
            &mut unmanaged.items,
            &before.unmanaged,
            &after.unmanaged,
            reselected,
            |e| &e.path,
            |e| Some(&mut e.disposition),
        );
    }
}

/// Apply one repo-file selection to `rpm`: at `path`, when it has more
/// than one variant, the variant whose content hashes to `target` is
/// `Selected` and every other `Alternative`.
///
/// A selection that changes the selected version is an operator's edit
/// of the path (spec § 6.2), as on every other variant kind: every
/// decided entry there is marked `edited`, keeping its include and reason,
/// and `carry_path_include` later hands the path's include to the
/// selected entry. Selecting the version already selected, or one the
/// path does not have, changes nothing. A locked or informational entry
/// is left as it is.
///
/// The projection calls this as it replays the op, not after replay, so a
/// later repo op reads the sections and keys of the version selected at
/// that point, and the mark stays when a later selection returns to the
/// first version.
pub fn select_repo_file(rpm: &mut RpmSection, path: &str, target: &ContentHash) {
    let at_path = || rpm.repo_files.iter().filter(|e| e.path == path);
    let is_target = |e: &RepoFile| ContentHash::from_content(e.content.as_bytes()) == *target;
    if at_path().count() < 2 || !at_path().any(is_target) {
        return;
    }
    let changed =
        !at_path().any(|e| e.variant_selection == VariantSelection::Selected && is_target(e));
    for entry in rpm.repo_files.iter_mut().filter(|e| e.path == path) {
        entry.variant_selection = if ContentHash::from_content(entry.content.as_bytes()) == *target
        {
            VariantSelection::Selected
        } else {
            VariantSelection::Alternative
        };
        if changed && let Disposition::Decided { edited, .. } = &mut entry.disposition {
            *edited = true;
        }
    }
}

/// Of the rows at `variants`, one path's versions, the one `is_target`
/// finds is `Selected` and every other `Alternative`. When it finds none
/// the selection stays as it is, so a path never ends with no version to
/// ship; an op that names no version is refused before it gets here
/// ([`validate_select`]).
fn select_version<T>(
    rows: &mut [T],
    variants: &[usize],
    is_target: impl Fn(&T) -> bool,
    selection: impl Fn(&mut T) -> &mut VariantSelection,
) {
    let Some(chosen) = variants.iter().copied().find(|&i| is_target(&rows[i])) else {
        return;
    };
    for &i in variants {
        *selection(&mut rows[i]) = if i == chosen {
            VariantSelection::Selected
        } else {
            VariantSelection::Alternative
        };
    }
}

/// Materialize variant state for the config section.
fn materialize_config_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
    affected_paths: &HashSet<String>,
) {
    let Some(ref mut config) = snap.config else {
        return;
    };

    // Add user-created variants as new entries
    for (path, user_map) in &state.user_variants {
        let template = config.files.iter().find(|e| e.path == *path).cloned();
        // Only add if this path is actually a config path (template exists)
        if template.is_none() && !config.files.iter().any(|e| e.path == *path) {
            continue;
        }
        for (hash, content) in user_map {
            if state
                .discarded
                .get(path)
                .map(|d| d.contains(hash))
                .unwrap_or(false)
            {
                continue;
            }
            let already_exists = config.files.iter().any(|e| {
                e.path == *path && ContentHash::from_content(e.content.as_bytes()) == *hash
            });
            if already_exists {
                continue;
            }
            let mut entry = template.clone().unwrap_or_else(|| ConfigFileEntry {
                path: path.clone(),
                disposition: Disposition::included(),
                ..Default::default()
            });
            entry.content = content.clone();
            entry.aggregate = None;
            entry.variant_selection = VariantSelection::Alternative;
            config.files.push(entry);
        }
    }

    // Remove discarded variants
    for (path, disc_set) in &state.discarded {
        config.files.retain(|e| {
            if e.path != *path {
                return true;
            }
            let hash = ContentHash::from_content(e.content.as_bytes());
            !disc_set.contains(&hash)
        });
    }

    // Apply selection and derive VariantSelection
    for path in affected_paths {
        let variants: Vec<usize> = config
            .files
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path == *path)
            .map(|(i, _)| i)
            .collect();

        if variants.is_empty() {
            continue;
        }

        if variants.len() == 1 {
            config.files[variants[0]].variant_selection = VariantSelection::Only;
            continue;
        }

        if let Some(target) = state.selected.get(path) {
            select_version(
                &mut config.files,
                &variants,
                |e| ContentHash::from_content(e.content.as_bytes()) == *target,
                |e| &mut e.variant_selection,
            );
        }
    }
}

/// Materialize variant state for the drop-in section.
fn materialize_dropin_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
    affected_paths: &HashSet<String>,
) {
    let Some(ref mut services) = snap.units else {
        return;
    };

    // Add user-created variants as new entries
    for (path, user_map) in &state.user_variants {
        let template = services.drop_ins.iter().find(|e| e.path == *path).cloned();
        if template.is_none() {
            continue; // This path isn't a drop-in
        }
        for (hash, content) in user_map {
            if state
                .discarded
                .get(path)
                .map(|d| d.contains(hash))
                .unwrap_or(false)
            {
                continue;
            }
            let already_exists = services.drop_ins.iter().any(|e| {
                e.path == *path && ContentHash::from_content(e.content.as_bytes()) == *hash
            });
            if already_exists {
                continue;
            }
            let mut entry = template.clone().unwrap_or_else(|| SystemdDropIn {
                path: path.clone(),
                disposition: Disposition::included(),
                ..Default::default()
            });
            entry.content = content.clone();
            entry.aggregate = None;
            entry.variant_selection = VariantSelection::Alternative;
            services.drop_ins.push(entry);
        }
    }

    // Remove discarded variants
    for (path, disc_set) in &state.discarded {
        services.drop_ins.retain(|e| {
            if e.path != *path {
                return true;
            }
            let hash = ContentHash::from_content(e.content.as_bytes());
            !disc_set.contains(&hash)
        });
    }

    // Apply selection and derive VariantSelection
    for path in affected_paths {
        let variants: Vec<usize> = services
            .drop_ins
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path == *path)
            .map(|(i, _)| i)
            .collect();

        if variants.is_empty() {
            continue;
        }

        if variants.len() == 1 {
            services.drop_ins[variants[0]].variant_selection = VariantSelection::Only;
            continue;
        }

        if let Some(target) = state.selected.get(path) {
            select_version(
                &mut services.drop_ins,
                &variants,
                |e| ContentHash::from_content(e.content.as_bytes()) == *target,
                |e| &mut e.variant_selection,
            );
        }
    }
}

/// Materialize variant state for the quadlet section.
fn materialize_quadlet_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
    affected_paths: &HashSet<String>,
) {
    let Some(ref mut containers) = snap.containers else {
        return;
    };

    // Add user-created variants as new entries
    for (path, user_map) in &state.user_variants {
        let template = containers
            .quadlet_units
            .iter()
            .find(|e| e.path == *path)
            .cloned();
        if template.is_none() {
            continue; // This path isn't a quadlet
        }
        for (hash, content) in user_map {
            if state
                .discarded
                .get(path)
                .map(|d| d.contains(hash))
                .unwrap_or(false)
            {
                continue;
            }
            let already_exists = containers.quadlet_units.iter().any(|e| {
                e.path == *path && ContentHash::from_content(e.content.as_bytes()) == *hash
            });
            if already_exists {
                continue;
            }
            let mut entry = template.clone().unwrap_or_else(|| QuadletUnit {
                path: path.clone(),
                disposition: Disposition::included(),
                ..Default::default()
            });
            entry.content = content.clone();
            entry.aggregate = None;
            entry.variant_selection = VariantSelection::Alternative;
            containers.quadlet_units.push(entry);
        }
    }

    // Remove discarded variants
    for (path, disc_set) in &state.discarded {
        containers.quadlet_units.retain(|e| {
            if e.path != *path {
                return true;
            }
            let hash = ContentHash::from_content(e.content.as_bytes());
            !disc_set.contains(&hash)
        });
    }

    // Apply selection and derive VariantSelection
    for path in affected_paths {
        let variants: Vec<usize> = containers
            .quadlet_units
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path == *path)
            .map(|(i, _)| i)
            .collect();

        if variants.is_empty() {
            continue;
        }

        if variants.len() == 1 {
            containers.quadlet_units[variants[0]].variant_selection = VariantSelection::Only;
            continue;
        }

        if let Some(target) = state.selected.get(path) {
            select_version(
                &mut containers.quadlet_units,
                &variants,
                |e| ContentHash::from_content(e.content.as_bytes()) == *target,
                |e| &mut e.variant_selection,
            );
        }
    }
}

/// Materialize variant state for the compose section (select-only).
///
/// Compose files take no edits, so they have no user variants or discards.
/// Only applies selection flags: a file with a configuration row ships the
/// version that row does ([`compose_config_row`]), whatever an op on the
/// compose row selected, and any other the one in `state.selected`. Runs
/// after the config section, whose selection it reads.
fn materialize_compose_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
    affected_paths: &HashSet<String>,
) {
    let Some(ref mut containers) = snap.containers else {
        return;
    };

    for path in affected_paths {
        let variants: Vec<usize> = containers
            .compose_files
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path == *path)
            .map(|(i, _)| i)
            .collect();

        if variants.is_empty() {
            continue;
        }

        if variants.len() == 1 {
            containers.compose_files[variants[0]].variant_selection = VariantSelection::Only;
            continue;
        }

        let rows = variants.iter().map(|&i| &containers.compose_files[i]);
        let target = match compose_config_row(snap.config.as_ref(), rows, path) {
            Some(row) => shipped_host_version(snap.config.as_ref(), state, row),
            None => state.selected.get(path).cloned(),
        };
        if let Some(target) = target {
            select_version(
                &mut containers.compose_files,
                &variants,
                |e| e.version_key() == target,
                |e| &mut e.variant_selection,
            );
        }
    }
}

/// The path of the configuration row that decides which version of the
/// compose file at `path` ships, `rows` being its versions: the row of the
/// same file, when the hosts' versions in it are the same set of texts. The
/// containers section writes a path without its leading `/`. Where either
/// lacks a text, such as one too large for the configuration to hold, a
/// choice in one can name a version the other has not, so each keeps its
/// own. A version an operator's edit made is no host's and has no
/// prevalence, so an edit changes nothing here.
fn compose_config_row<'a>(
    config: Option<&'a ConfigSection>,
    rows: impl Iterator<Item = &'a ComposeFile>,
    path: &str,
) -> Option<&'a str> {
    let path = path.trim_start_matches('/');
    let copies: Vec<&ConfigFileEntry> = config?
        .files
        .iter()
        .filter(|e| e.path.trim_start_matches('/') == path && e.aggregate.is_some())
        .collect();
    let first = copies.first()?;
    let in_config: BTreeSet<Option<&str>> =
        copies.iter().map(|e| Some(e.content.as_str())).collect();
    let in_containers: BTreeSet<Option<&str>> = rows.map(|e| e.raw_content.as_deref()).collect();
    (in_config == in_containers).then_some(first.path.as_str())
}

/// Whether the compose file at `path` has more than one version and a
/// configuration row that decides which one ships ([`compose_config_row`]).
pub fn compose_version_decided_in_config(snap: &InspectionSnapshot, path: &str) -> bool {
    let rows = || {
        let containers = snap.containers.iter();
        containers
            .flat_map(|c| &c.compose_files)
            .filter(|e| e.path == path)
    };
    rows().count() > 1 && compose_config_row(snap.config.as_ref(), rows(), path).is_some()
}

/// The path of each compose file whose version the configuration decides.
fn compose_paths_decided_in_config(snap: &InspectionSnapshot) -> BTreeSet<String> {
    let containers = snap.containers.iter();
    containers
        .flat_map(|c| &c.compose_files)
        .filter(|e| compose_version_decided_in_config(snap, &e.path))
        .map(|e| e.path.clone())
        .collect()
}

/// The hosts' version that the configuration row at `path` ships: the
/// selected one, or for an edit the one it was made from.
fn shipped_host_version(
    config: Option<&ConfigSection>,
    state: &VariantProjectionState,
    path: &str,
) -> Option<ContentHash> {
    let shipped = config?
        .files
        .iter()
        .find(|e| e.path == path && e.variant_selection != VariantSelection::Alternative)?;
    let shipped = ContentHash::from_content(shipped.content.as_bytes());
    let origin = state
        .edit_origins
        .get(path)
        .and_then(|origins| origins.get(&shipped));
    Some(origin.cloned().unwrap_or(shipped))
}

/// Materialize variant state for the language environment section.
///
/// LanguageEnv items are structured carriers (package lists) with no
/// `variant_selection` field and no user variants or discards. An
/// environment's include is one decision, the last `SetInclude` or
/// `SelectVariant` on it (`state.language_env_include`), and it goes to
/// exactly one variant: the selected one (`state.selected_language_env`,
/// matched via `AggregateMergeable::content_variant_key`), or with no
/// selection the first, which is the merge's most prevalent. Every other
/// variant of that ecosystem at the path is excluded, or two `npm ci`
/// blocks would install over the same staged manifests. Running after
/// replay, this also keeps an explicit exclusion that a selection made
/// earlier would otherwise undo.
///
/// The variants are the items `SetInclude` reached
/// (`is_language_env_at`). Another ecosystem at the same path keeps its
/// own disposition. A single variant keeps the disposition the replay gave
/// it.
fn materialize_language_env_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
) {
    use inspectah_core::aggregate::merge::AggregateMergeable;

    let Some(ref mut nrs) = snap.non_rpm_software else {
        return;
    };

    let named: HashSet<&(String, String)> = state
        .language_env_include
        .keys()
        .chain(&state.language_env_selected)
        .collect();
    for key in named {
        let (ecosystem, path) = key;
        let variants: Vec<usize> = nrs
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| is_language_env_at(e, ecosystem, path))
            .map(|(i, _)| i)
            .collect();
        if variants.len() < 2 {
            continue;
        }
        // A selection alone keeps the path's include (spec § 6.2).
        let path_included = variants
            .iter()
            .any(|&i| nrs.items[i].disposition.is_included());
        let include = state
            .language_env_include
            .get(key)
            .copied()
            .unwrap_or(path_included);
        // The variant that carried the path's include before this pass:
        // the included one, or with none the first, the merge's most
        // prevalent.
        let default_carrier = variants
            .iter()
            .copied()
            .find(|&i| nrs.items[i].disposition.is_included())
            .or_else(|| variants.first().copied());

        let identity = language_env_identity(ecosystem, path);
        let carrier = match state.selected_language_env.get(&identity) {
            Some(selected_hash) => variants.iter().copied().find(|&idx| {
                nrs.items[idx]
                    .content_variant_key()
                    .and_then(|key| ContentHash::new(key.into_owned()).ok())
                    .is_some_and(|hash| hash == *selected_hash)
            }),
            None => variants.first().copied(),
        }
        .or(default_carrier);
        let mut dispositions: Vec<&mut Disposition> = nrs
            .items
            .iter_mut()
            .enumerate()
            .filter(|(idx, _)| variants.contains(idx))
            .map(|(_, item)| &mut item.disposition)
            .collect();
        // The include here is always an operator's (a `SetInclude`), and a
        // selection that moves the carrier changes what ships, so either
        // is an edit, even when no row was edited before.
        let moved = state.language_env_selected.contains(key)
            && (carrier != default_carrier || state.language_env_reselected.contains(key));
        let edit = path_included != include || moved;
        let carrier = carrier.and_then(|c| variants.iter().position(|&idx| idx == c));
        move_path_disposition(&mut dispositions, include, carrier, edit);
    }
}

/// Moves one path's disposition onto its carrier: the carrier takes
/// `include`, every other decided entry at the path is excluded, and each
/// keeps the path's reason and `edited` (set when an operator op set any
/// entry there, or when `edit` says this move is itself an operator's
/// change of the path's include). The path's reason is the included
/// entry's, or the first decided entry's when none is. A locked or
/// informational entry offers no decision and is left as it is.
fn move_path_disposition(
    entries: &mut [&mut Disposition],
    include: bool,
    carrier: Option<usize>,
    edit: bool,
) {
    let decided = || {
        entries.iter().filter_map(|d| match &**d {
            Disposition::Decided {
                include,
                reason,
                edited,
            } => Some((*include, reason, *edited)),
            Disposition::Locked { .. } | Disposition::Informational { .. } => None,
        })
    };
    let Some(reason) = decided()
        .find(|(included, _, _)| *included)
        .or_else(|| decided().next())
        .map(|(_, reason, _)| reason.clone())
    else {
        return;
    };
    let edited = edit || decided().any(|(_, _, edited)| edited);
    for (i, d) in entries.iter_mut().enumerate() {
        if d.is_decided() {
            **d = Disposition::Decided {
                include: include && Some(i) == carrier,
                reason: reason.clone(),
                edited,
            };
        }
    }
}

/// Materialize variant state for the unmanaged-file section (select-only).
///
/// UnmanagedFile items use `content_hash` as the variant key, and only an
/// offered entry is a variant (spec § 6.2). Only applies selection flags
/// based on `state.selected`. A sole offered entry beside observations is
/// `Selected`, as the merge leaves it, so the path's include stays on it
/// (`carry_path_include`) and no observation is included.
fn materialize_unmanaged_file_variants(
    snap: &mut InspectionSnapshot,
    state: &VariantProjectionState,
    affected_paths: &HashSet<String>,
) {
    let Some(ref mut ufs) = snap.unmanaged_files else {
        return;
    };

    for path in affected_paths {
        let variants: Vec<usize> = ufs
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| e.path == *path && e.is_offered())
            .map(|(i, _)| i)
            .collect();

        if variants.is_empty() {
            continue;
        }

        if variants.len() == 1 {
            let observed = ufs.items.iter().filter(|e| e.path == *path).count() > 1;
            ufs.items[variants[0]].variant_selection = if observed {
                VariantSelection::Selected
            } else {
                VariantSelection::Only
            };
            continue;
        }

        if let Some(target) = state.selected.get(path) {
            select_version(
                &mut ufs.items,
                &variants,
                |e| ContentHash::new(e.content_hash.clone()).is_ok_and(|h| h == *target),
                |e| &mut e.variant_selection,
            );
        }
    }
}

/// Give each multi-variant path one disposition, carried by its selected
/// variant, with the path's reason and `edited` (see
/// `move_path_disposition`).
///
/// A path's include is a decision about the path: `SetInclude` sets it on
/// every variant there, and a unit toggle cascades to every drop-in
/// variant. Which content ships is the selection's decision. So after
/// replay, a path is included when any variant at it is, and then only
/// the `Selected` variant carries that include; every `Alternative` is
/// excluded. The renderer reads dispositions alone, so the shipped file is
/// always the selected one, and a path never offers two included contents
/// (which the stager would withhold as a conflict).
///
/// Covers every kind with a `variant_selection` field: config files,
/// drop-ins, quadlets, compose files, unmanaged files and repo files.
/// Language
/// environments carry no such field; `materialize_language_env_variants`
/// gives their include to one variant. A path with a single
/// entry, or with no `Selected` entry (a single-host snapshot), is left
/// as it is.
pub fn carry_path_include(snap: &mut InspectionSnapshot) {
    if let Some(config) = snap.config.as_mut() {
        carry_include(
            &mut config.files,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
    }
    if let Some(units) = snap.units.as_mut() {
        carry_include(
            &mut units.drop_ins,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
    }
    if let Some(containers) = snap.containers.as_mut() {
        carry_include(
            &mut containers.quadlet_units,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
        carry_include(
            &mut containers.compose_files,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
    }
    if let Some(unmanaged) = snap.unmanaged_files.as_mut() {
        carry_include(
            &mut unmanaged.items,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
    }
    if let Some(rpm) = snap.rpm.as_mut() {
        carry_include(
            &mut rpm.repo_files,
            |e| &e.path,
            |e| e.variant_selection,
            |e| &mut e.disposition,
        );
    }
}

/// [`carry_path_include`] over one section's rows.
fn carry_include<T>(
    rows: &mut [T],
    path: fn(&T) -> &str,
    selection: fn(&T) -> VariantSelection,
    disposition: fn(&mut T) -> &mut Disposition,
) {
    let mut by_path: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, row) in rows.iter().enumerate() {
        by_path.entry(path(row)).or_default().push(idx);
    }
    let groups: Vec<Vec<usize>> = by_path
        .into_values()
        .filter(|idxs| idxs.len() > 1)
        .collect();
    for idxs in groups {
        let Some(&selected) = idxs
            .iter()
            .find(|&&i| selection(&rows[i]) == VariantSelection::Selected)
        else {
            continue;
        };
        let path_included = idxs
            .iter()
            .any(|&i| disposition(&mut rows[i]).is_included());
        let carrier = idxs.iter().position(|&i| i == selected);
        let mut entries: Vec<&mut Disposition> = rows
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| idxs.contains(i))
            .map(|(_, row)| disposition(row))
            .collect();
        // Moving the include to the selected entry changes no path's
        // include, so it records no edit of its own.
        move_path_disposition(&mut entries, path_included, carrier, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::aggregate::merge::AggregateMergeable;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::nonrpm::{
        LanguagePackage, NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
    };

    /// SelectVariant on a language-env item updates the `include` flag to
    /// reflect the chosen variant (not just the first/most-prevalent).
    #[test]
    fn select_variant_language_env_flips_include() {
        // Two pip envs at the same path with different package lists.
        let item_a = NonRpmItem {
            path: "/opt/app/venv".into(),
            method: inspectah_core::util::METHOD_PIP_DIST_INFO.into(),
            disposition: Disposition::included(),
            packages: vec![LanguagePackage {
                name: "requests".into(),
                version: "2.28.0".into(),
                pinned: false,
            }],
            ..Default::default()
        };
        let item_b = NonRpmItem {
            path: "/opt/app/venv".into(),
            method: inspectah_core::util::METHOD_PIP_DIST_INFO.into(),
            disposition: Disposition::included(),
            packages: vec![LanguagePackage {
                name: "requests".into(),
                version: "2.31.0".into(),
                pinned: false,
            }],
            ..Default::default()
        };

        // Compute the content hash for item_b (the one we will select).
        let target_key = item_b
            .content_variant_key()
            .expect("language env items have a content variant key");
        let target_hash = ContentHash::new(target_key.into_owned()).expect("valid hex hash");

        let mut snap = InspectionSnapshot {
            schema_version: 1,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![item_a, item_b],
                ..Default::default()
            }),
            ..Default::default()
        };

        // Build projection state: select item_b's hash for the path.
        let mut state = VariantProjectionState::default();
        let item_id = ItemId::LanguageEnv {
            ecosystem: "pip".into(),
            path: "/opt/app/venv".into(),
        };
        apply_select(&mut state, &item_id, &target_hash);

        // Materialize and verify.
        materialize_variants(&mut snap, &state);

        let items = &snap.non_rpm_software.as_ref().unwrap().items;
        assert_eq!(items.len(), 2, "both variants should still exist");

        // item_b (index 1) should have include=true (selected).
        let b_key = items[1].content_variant_key().expect("key exists");
        let b_hash = ContentHash::new(b_key.into_owned()).unwrap();
        assert_eq!(b_hash, target_hash);
        assert!(
            items[1].disposition.is_included(),
            "selected variant should have include=true"
        );
        assert!(
            !items[0].disposition.is_included(),
            "the other variant should have include=false"
        );
    }

    /// Selection is the include for a language environment, so it is
    /// exclusive within one environment identity (ecosystem plus path): the
    /// previously included alternative is excluded. An environment of
    /// another ecosystem at the same path is a separate identity, and its
    /// own selection survives replay alongside the first.
    #[test]
    fn language_selection_is_exclusive_within_each_ecosystem() {
        let env = |method: &str, version: &str, included: bool| NonRpmItem {
            path: "opt/app".into(),
            method: method.into(),
            disposition: Disposition::from_bool(included),
            packages: vec![LanguagePackage {
                name: "example".into(),
                version: version.into(),
                pinned: false,
            }],
            ..Default::default()
        };
        let hash = |item: &NonRpmItem| {
            ContentHash::new(item.content_variant_key().unwrap().into_owned()).unwrap()
        };
        let items = vec![
            env("npm lockfile", "1", true),
            env("npm lockfile", "2", false),
            env("gem lockfile", "1", true),
            env("gem lockfile", "2", false),
        ];
        let npm_b = hash(&items[1]);
        let gem_b = hash(&items[3]);
        let base = InspectionSnapshot {
            non_rpm_software: Some(NonRpmSoftwareSection {
                items,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut state = VariantProjectionState::default();

        for (ecosystem, target, expected) in [
            ("npm", npm_b, vec![false, true, true, false]),
            ("gem", gem_b, vec![false, true, false, true]),
        ] {
            apply_select(
                &mut state,
                &ItemId::LanguageEnv {
                    ecosystem: ecosystem.into(),
                    path: "opt/app".into(),
                },
                &target,
            );

            // Match session replay: project from the original snapshot.
            let mut projected = base.clone();
            materialize_variants(&mut projected, &state);
            let actual: Vec<bool> = projected
                .non_rpm_software
                .as_ref()
                .unwrap()
                .items
                .iter()
                .map(|item| item.disposition.is_included())
                .collect();

            assert_eq!(actual, expected, "after selecting {ecosystem}");
        }
    }

    /// SelectVariant on an unmanaged-file item sets `variant_selection`
    /// to `Selected` for the chosen variant and `Alternative` for others.
    #[test]
    fn select_variant_unmanaged_file_flips_selection() {
        // Use ContentHash::from_content to generate valid 64-char hex hashes
        let hash_a = ContentHash::from_content(b"content-a");
        let hash_b = ContentHash::from_content(b"content-b");

        let file_a = UnmanagedFile {
            path: "/opt/app/config.yaml".into(),
            content_hash: hash_a.as_str().to_string(),
            disposition: Disposition::included(),
            variant_selection: VariantSelection::default(),
            ..Default::default()
        };
        let file_b = UnmanagedFile {
            path: "/opt/app/config.yaml".into(),
            content_hash: hash_b.as_str().to_string(),
            disposition: Disposition::included(),
            variant_selection: VariantSelection::default(),
            ..Default::default()
        };

        // Select file_b (the non-first variant).
        let target_hash = hash_b;

        let mut snap = InspectionSnapshot {
            schema_version: 1,
            unmanaged_files: Some(UnmanagedFileSection {
                items: vec![file_a, file_b],
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut state = VariantProjectionState::default();
        let item_id = ItemId::UnmanagedFile {
            path: "/opt/app/config.yaml".into(),
        };
        apply_select(&mut state, &item_id, &target_hash);

        materialize_variants(&mut snap, &state);
        carry_path_include(&mut snap);

        let items = &snap.unmanaged_files.as_ref().unwrap().items;
        assert_eq!(items.len(), 2);

        // file_a should be Alternative, file_b should be Selected.
        assert_eq!(
            items[0].variant_selection,
            VariantSelection::Alternative,
            "non-selected variant should be Alternative"
        );
        assert_eq!(
            items[1].variant_selection,
            VariantSelection::Selected,
            "selected variant should be Selected"
        );
        // The path's include moves to the selected variant alone.
        let included: Vec<bool> = items.iter().map(|i| i.disposition.is_included()).collect();
        assert_eq!(included, vec![false, true]);
    }
}
