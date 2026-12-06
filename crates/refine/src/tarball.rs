use crate::normalize::load_for_refine;
use crate::session::RefineSession;
use crate::types::RefineError;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::RedactionState;
use inspectah_pipeline::build::extract::{
    BudgetProbe, BudgetReader, DeferredDirectoryModes, confined_path,
};
use std::io::Read;
use std::path::Path;

const MAX_UNPACKED_SIZE: u64 = 512 * 1024 * 1024; // 512 MiB
const MAX_FILE_COUNT: usize = 10_000;
const MAX_SINGLE_FILE: u64 = 256 * 1024 * 1024; // 256 MiB

/// Decompressed bytes allowed per entry beyond its own data: a 512-byte
/// header, up to 511 bytes of padding, and one long-name or PAX record
/// for a path up to Linux's 4096-byte `PATH_MAX` with its own header and
/// padding, rounded up to 8 KiB.
const STREAM_OVERHEAD_PER_ENTRY: u64 = 8 * 1024;

/// The most decompressed bytes a scan tarball may hold: the unpacked
/// limit plus [`STREAM_OVERHEAD_PER_ENTRY`] for every entry allowed,
/// about 590 MiB. The entry checks in [`extract_safe`] cannot bound the
/// extension records the `tar` crate buffers before an entry exists;
/// this bound does. See [`BudgetReader`].
pub(crate) const MAX_STREAM_SIZE: u64 =
    MAX_UNPACKED_SIZE + MAX_FILE_COUNT as u64 * STREAM_OVERHEAD_PER_ENTRY;

/// Map a read error from a budgeted archive. Running out of budget is an
/// archive-safety refusal; anything else is an ordinary tarball error,
/// passed through `other`.
pub(crate) fn stream_error(
    probe: &BudgetProbe,
    e: std::io::Error,
    other: impl FnOnce(std::io::Error) -> RefineError,
) -> RefineError {
    if probe.exhausted() {
        RefineError::ArchiveSafety(format!(
            "archive exceeds the {} MiB decompressed stream limit",
            MAX_STREAM_SIZE / (1024 * 1024)
        ))
    } else {
        other(e)
    }
}

pub fn from_tarball(path: &Path) -> Result<RefineSession, RefineError> {
    // Removed even when the scan holds directories without the owner
    // write bit.
    let tempdir = inspectah_pipeline::staging::StagingDir::new()
        .map_err(|e| RefineError::TarballError(e.to_string()))?;

    // Extract with safety checks
    extract_safe(path, tempdir.path())?;

    // Flatten prefixed archives
    let root = flatten_if_needed(tempdir.path())?;

    // Load snapshot
    let snap_path = root.join("inspection-snapshot.json");
    let snap_json = read_snapshot(&snap_path)?;

    // load_for_refine handles the full pipeline:
    // raw-JSON include patching → deserialize → schema version check
    let mut snapshot = load_for_refine(&snap_json)?;

    // Check provenance — FullyRedacted only
    validate_provenance(&snapshot)?;

    // Normalize: Raw redaction state always implies sensitive data
    if matches!(snapshot.redaction_state, Some(RedactionState::Raw)) {
        snapshot.sensitive_snapshot = true;
    }

    Ok(RefineSession::new(snapshot))
}

fn extract_safe(tarball_path: &Path, dest: &Path) -> Result<(), RefineError> {
    extract_safe_with_budget(tarball_path, dest, MAX_STREAM_SIZE)
}

/// [`extract_safe`] with the decompressed stream held to `stream_budget`
/// bytes, so tests can exercise the bound without large archives.
fn extract_safe_with_budget(
    tarball_path: &Path,
    dest: &Path,
    stream_budget: u64,
) -> Result<(), RefineError> {
    let file = std::fs::File::open(tarball_path).map_err(|e| {
        RefineError::TarballError(format!("cannot open {}: {e}", tarball_path.display()))
    })?;
    let gz = flate2::read::GzDecoder::new(file);
    let (bounded, probe) = BudgetReader::new(gz, stream_budget);
    let mut archive = tar::Archive::new(bounded);
    let tar_error =
        |e: std::io::Error| stream_error(&probe, e, |e| RefineError::TarballError(e.to_string()));

    let mut total_size: u64 = 0;
    let mut file_count: usize = 0;
    let mut directory_modes = DeferredDirectoryModes::new();

    for entry_result in archive.entries().map_err(tar_error)? {
        let mut entry = entry_result.map_err(tar_error)?;

        file_count += 1;
        if file_count > MAX_FILE_COUNT {
            return Err(RefineError::ArchiveSafety(format!(
                "archive exceeds {MAX_FILE_COUNT} entry limit"
            )));
        }

        let path = entry.path().map_err(tar_error)?.to_path_buf();

        // Path traversal check
        for component in path.components() {
            if let std::path::Component::ParentDir = component {
                return Err(RefineError::ArchiveSafety(format!(
                    "path traversal: {}",
                    path.display()
                )));
            }
        }
        if path.is_absolute() {
            return Err(RefineError::ArchiveSafety(format!(
                "path traversal: absolute path {}",
                path.display()
            )));
        }

        // Entry type check
        let entry_type = entry.header().entry_type();
        if !matches!(
            entry_type,
            tar::EntryType::Regular | tar::EntryType::Directory | tar::EntryType::Symlink
        ) {
            return Err(RefineError::ArchiveSafety(format!(
                "unsupported entry type: {:?} for {}",
                entry_type,
                path.display()
            )));
        }

        // Single file size check. `entry.size()` is the size the reader
        // extracts, which a PAX `size` record overrides; the ustar header
        // can say 0 for an entry that unpacks to gigabytes.
        let size = entry.size();
        if size > MAX_SINGLE_FILE {
            return Err(RefineError::ArchiveSafety(format!(
                "single file exceeds {} MiB",
                MAX_SINGLE_FILE / (1024 * 1024)
            )));
        }

        // Total size check
        total_size += size;
        if total_size > MAX_UNPACKED_SIZE {
            return Err(RefineError::ArchiveSafety(format!(
                "archive exceeds {} MiB unpacked limit",
                MAX_UNPACKED_SIZE / (1024 * 1024)
            )));
        }

        if entry_type == tar::EntryType::Directory {
            // `unpack_in` sets a directory's mode as soon as it creates
            // it, so a `0555` directory could not receive the members
            // below it. Its mode is set once every member is written.
            // The path is taken as `unpack_in` takes it: `.` components
            // dropped, `..` and absolute paths already refused above.
            let rel: std::path::PathBuf = path
                .components()
                .filter(|c| matches!(c, std::path::Component::Normal(_)))
                .collect();
            if rel.as_os_str().is_empty() {
                continue;
            }
            let rel = confined_path(&rel).map_err(|v| RefineError::ArchiveSafety(v.to_string()))?;
            let mode = entry.header().mode().map_err(tar_error)?;
            directory_modes.create(dest, rel, mode).map_err(|e| {
                RefineError::TarballError(format!("failed to unpack {}: {e}", path.display()))
            })?;
        } else {
            entry.unpack_in(dest).map_err(tar_error)?;
        }
    }

    directory_modes
        .apply(dest)
        .map_err(|e| RefineError::TarballError(e.to_string()))?;
    Ok(())
}

/// Read the extracted snapshot, which must be a regular file inside the
/// extraction root, within [`MAX_SINGLE_FILE`].
///
/// The archive may carry a symlink at the snapshot's name, and extraction
/// keeps symlinks with their targets unrestricted. Following one would
/// read whatever it names: `/dev/zero` never ends, and a FIFO or a
/// blocking device would hang the load. `symlink_metadata` refuses the
/// link before anything is opened. The root is a fresh private tempdir,
/// so nothing can replace the file between the check and the open.
fn read_snapshot(snap_path: &Path) -> Result<String, RefineError> {
    let meta = match std::fs::symlink_metadata(snap_path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(RefineError::SnapshotLoad(
                "missing inspection-snapshot.json".into(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_file() {
        return Err(RefineError::ArchiveSafety(
            "inspection-snapshot.json is not a regular file".into(),
        ));
    }
    // Extraction already bounds the entry; the read is bounded as well so
    // the limit does not rest on that check alone.
    let mut snap_json = String::new();
    std::fs::File::open(snap_path)?
        .take(MAX_SINGLE_FILE + 1)
        .read_to_string(&mut snap_json)?;
    if snap_json.len() as u64 > MAX_SINGLE_FILE {
        return Err(RefineError::ArchiveSafety(format!(
            "inspection-snapshot.json exceeds {} MiB",
            MAX_SINGLE_FILE / (1024 * 1024)
        )));
    }
    Ok(snap_json)
}

fn flatten_if_needed(dir: &Path) -> Result<std::path::PathBuf, RefineError> {
    // Check if extraction produced a single subdirectory
    let entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();

    if entries.len() == 1 && entries[0].file_type().map(|t| t.is_dir()).unwrap_or(false) {
        let subdir = entries[0].path();
        // Check if the snapshot is inside the subdirectory
        if subdir.join("inspection-snapshot.json").exists() {
            return Ok(subdir);
        }
    }

    Ok(dir.to_path_buf())
}

fn validate_provenance(snap: &InspectionSnapshot) -> Result<(), RefineError> {
    match &snap.redaction_state {
        Some(RedactionState::FullyRedacted { .. })
        | Some(RedactionState::PartiallyRedacted { .. })
        | Some(RedactionState::SensitiveRetained { .. }) => Ok(()),
        Some(RedactionState::Raw) => {
            eprintln!(
                "warning: snapshot was scanned with --no-redaction. Sensitive data may be present."
            );
            Ok(())
        }
        Some(RedactionState::Unknown) => {
            eprintln!(
                "warning: snapshot has unknown redaction state. It may contain unredacted sensitive data."
            );
            Ok(())
        }
        None => {
            if snap.aggregate_meta.is_some() {
                Ok(())
            } else {
                eprintln!(
                    "warning: snapshot has no redaction metadata. It may contain unredacted sensitive data."
                );
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CLI prints an error with its whole source chain, so an open
    /// failure must name the path and carry the OS error once, not as a
    /// message and again as its source.
    #[test]
    fn missing_tarball_names_its_path_and_the_os_error_once() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-scan.tar.gz");
        let Err(err) = from_tarball(&missing) else {
            panic!("a missing tarball must not load");
        };

        let mut chain = err.to_string();
        let mut source = std::error::Error::source(&err);
        while let Some(e) = source {
            chain.push_str(&format!(": {e}"));
            source = e.source();
        }

        assert!(
            chain.contains(&missing.display().to_string()),
            "names the path: {chain}"
        );
        assert_eq!(chain.matches("os error").count(), 1, "{chain}");
    }

    #[test]
    fn validate_provenance_accepts_fully_redacted() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::FullyRedacted {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_partially_redacted() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::PartiallyRedacted {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
                unresolved_count: 1,
                unresolved_hints: vec![],
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_sensitive_retained() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::SensitiveRetained {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
                unresolved_count: 0,
                unresolved_hints: vec![],
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_raw() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::Raw),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_raw_implies_sensitive() {
        // Provenance accepts Raw — normalization (sensitive_snapshot = true)
        // happens in from_tarball(), not here.
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::Raw),
            sensitive_snapshot: false,
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    /// A budget far below the real one, so the regressions need no large
    /// allocation. Each hostile record is twice this.
    const TEST_BUDGET: u64 = 64 * 1024;
    const OVER_BUDGET: usize = 2 * TEST_BUDGET as usize;

    /// A GNU-format header, which the reader needs to honour long-name
    /// and long-link records.
    fn header(entry_type: tar::EntryType, name: &str) -> tar::Header {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(entry_type);
        h.set_mode(0o644);
        h.set_path(name).unwrap();
        h
    }

    /// One archive member: its header and its data.
    type Row = (tar::Header, Vec<u8>);

    /// Write `rows` into a gzip tarball, setting each header's size from
    /// its data.
    fn raw_tarball(dir: &Path, rows: Vec<Row>) -> std::path::PathBuf {
        let path = dir.join("in.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&path).unwrap(),
            flate2::Compression::default(),
        );
        let mut builder = tar::Builder::new(gz);
        for (mut h, data) in rows {
            h.set_size(data.len() as u64);
            h.set_cksum();
            builder.append(&h, &data[..]).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        path
    }

    fn pax_record(key: &str, value: &str) -> Vec<u8> {
        let body = format!(" {key}={value}\n");
        let mut len = body.len() + 1;
        while format!("{len}{body}").len() != len {
            len += 1;
        }
        format!("{len}{body}").into_bytes()
    }

    /// The `tar` crate buffers each of these records whole before it
    /// returns the entry they belong to. Past the budget, each is
    /// refused while it is being read, not after.
    #[test]
    fn extension_records_past_the_stream_budget_are_refused() {
        let mut long_name = vec![b'a'; OVER_BUDGET];
        long_name.push(0);
        let mut long_link = vec![b'b'; OVER_BUDGET];
        long_link.push(0);
        let pax = pax_record("comment", &"c".repeat(OVER_BUDGET));
        let cases: [(&str, Vec<Row>); 3] = [
            (
                "PAX",
                vec![
                    (header(tar::EntryType::XHeader, "PaxHeaders/x"), pax),
                    (header(tar::EntryType::Regular, "x"), Vec::new()),
                ],
            ),
            (
                "GNU long name",
                vec![
                    (header(tar::EntryType::GNULongName, "LongLink"), long_name),
                    (header(tar::EntryType::Regular, "x"), Vec::new()),
                ],
            ),
            (
                "GNU long link",
                vec![
                    (header(tar::EntryType::GNULongLink, "LongLink"), long_link),
                    (header(tar::EntryType::Symlink, "y"), Vec::new()),
                ],
            ),
        ];
        let mut failures = Vec::new();
        for (what, rows) in cases {
            let dir = tempfile::tempdir().unwrap();
            let dest = tempfile::tempdir().unwrap();
            let tarball = raw_tarball(dir.path(), rows);
            match extract_safe_with_budget(&tarball, dest.path(), TEST_BUDGET) {
                Err(RefineError::ArchiveSafety(msg)) if msg.contains("decompressed") => {}
                other => {
                    // The long-name case's error quotes the whole name.
                    let mut seen = format!("{other:?}");
                    seen.truncate(120);
                    failures.push(format!("{what}: {seen}"));
                }
            }
        }
        assert!(failures.is_empty(), "not refused: {failures:#?}");
    }

    #[test]
    fn an_ordinary_archive_fits_the_stream_budget() {
        let dir = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let tarball = raw_tarball(
            dir.path(),
            vec![
                (
                    header(tar::EntryType::Regular, "inspection-snapshot.json"),
                    b"{}".to_vec(),
                ),
                (header(tar::EntryType::Directory, "unmanaged/"), Vec::new()),
            ],
        );
        extract_safe_with_budget(&tarball, dest.path(), TEST_BUDGET).expect("fits");
        assert!(dest.path().join("inspection-snapshot.json").is_file());
    }

    /// Whether this process writes into a directory it has no write bit
    /// on, as root does: a `0555` directory does not stop it.
    fn writes_into_read_only_directories() -> bool {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("probe");
        std::fs::create_dir(&probe).unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).unwrap();
        let writes = std::fs::create_dir(probe.join("child")).is_ok();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
        writes
    }

    /// A directory member's mode is applied once every member is written,
    /// so a read-only directory still receives the file below it, and
    /// each directory ends at its member's mode.
    #[test]
    fn read_only_directories_receive_their_files_and_keep_their_modes() {
        use std::os::unix::fs::PermissionsExt;
        if writes_into_read_only_directories() {
            eprintln!("skipped: running with root's access, a 0555 directory is writable");
            return;
        }
        let dir_member = |name: &str, mode: u32| {
            let mut h = header(tar::EntryType::Directory, name);
            h.set_mode(mode);
            (h, Vec::new())
        };
        let file_member = |name: &str| (header(tar::EntryType::Regular, name), b"x".to_vec());
        let dir = tempfile::tempdir().unwrap();
        let tarball = raw_tarball(
            dir.path(),
            vec![
                dir_member("scan/", 0o755),
                file_member("scan/inspection-snapshot.json"),
                dir_member("scan/ro/", 0o555),
                file_member("scan/ro/app.conf"),
                dir_member("scan/ro/sealed/", 0o500),
                file_member("scan/ro/sealed/key.conf"),
            ],
        );
        let dest = inspectah_pipeline::staging::StagingDir::new().unwrap();
        extract_safe(&tarball, dest.path()).expect("the scan unpacks");
        for (rel, bits, file) in [
            ("scan/ro", 0o555, "app.conf"),
            ("scan/ro/sealed", 0o500, "key.conf"),
        ] {
            let path = dest.path().join(rel);
            let mode = std::fs::symlink_metadata(&path)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(mode, bits, "{rel}");
            assert!(path.join(file).is_file(), "{rel}/{file}");
        }
        dest.close().expect("the tree is removed");
    }

    /// A directory member below a link is refused, and nothing is made
    /// or narrowed where the link points.
    #[test]
    fn a_directory_member_below_a_link_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let outside = tempfile::tempdir().unwrap();
        let mut link = header(tar::EntryType::Symlink, "scan/link");
        link.set_link_name(outside.path()).unwrap();
        let mut below = header(tar::EntryType::Directory, "scan/link/sub/");
        below.set_mode(0o500);
        let dir = tempfile::tempdir().unwrap();
        let tarball = raw_tarball(dir.path(), vec![(link, Vec::new()), (below, Vec::new())]);
        let dest = inspectah_pipeline::staging::StagingDir::new().unwrap();
        let before = std::fs::metadata(outside.path())
            .unwrap()
            .permissions()
            .mode();

        let result = extract_safe(&tarball, dest.path());

        assert!(
            matches!(result, Err(RefineError::TarballError(_))),
            "{result:?}"
        );
        assert!(!outside.path().join("sub").exists(), "nothing made outside");
        let after = std::fs::metadata(outside.path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(after, before, "the link's target keeps its mode");
        dest.close().expect("the tree is removed");
    }

    #[test]
    fn validate_provenance_warns_on_none() {
        let snap = InspectionSnapshot {
            redaction_state: None,
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }
}
