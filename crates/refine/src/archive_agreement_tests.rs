//! Every reader of an inspectah tarball agrees: each crafted archive the
//! shared reader refuses is refused by every reader, naming the same
//! member and rule, and each archive it accepts loads in every reader,
//! with the links and payloads its snapshot includes carried out of it
//! unchanged by the export and the payload read.
//!
//! The readers, each given the same limits: refine's load
//! ([`from_tarball_with_limits`]), refine's export source read
//! ([`extract_payload_dirs_with_limits`], with the archive's snapshot and
//! no uploads), aggregate's snapshot read ([`fleet_input::load_snapshot`])
//! and aggregate's payload read ([`PayloadStore::read_input_with_limits`],
//! whose refusal is an `InputRefused` warning, or `Err` for a limit) and
//! build's extraction ([`inspectah_pipeline::build::extract_context`],
//! into a staging directory). The reference refusal is what
//! [`read_archive`] itself returns.

use std::io::{Read, Write};
use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::archive::{
    ArchiveError, ArchiveLimits, ArchiveViolation, LimitKind, read_archive,
};
use inspectah_pipeline::fleet_input;
use inspectah_pipeline::fleet_payloads::{PayloadStore, PayloadWarning};

use crate::session::extract_payload_dirs_with_limits;
use crate::tarball::from_tarball_with_limits;
use crate::types::RefineError;

/// What one crafted member is.
#[derive(Clone)]
enum K {
    Dir,
    File(Vec<u8>),
    Link(&'static str),
    Hard(&'static str),
    Fifo,
    Sparse,
}

/// One raw member: a header and its data.
type Row = (tar::Header, Vec<u8>);

/// A GNU header with its name and link name written as raw bytes, so a
/// name the `tar` crate refuses to set (`..`, a leading `/`) can be
/// crafted.
fn member(name: &str, kind: K) -> Row {
    let mut h = tar::Header::new_gnu();
    let (entry_type, data, link) = match kind {
        K::Dir => (tar::EntryType::Directory, Vec::new(), None),
        K::File(d) => (tar::EntryType::Regular, d, None),
        K::Link(t) => (tar::EntryType::Symlink, Vec::new(), Some(t)),
        K::Hard(t) => (tar::EntryType::Link, Vec::new(), Some(t)),
        K::Fifo => (tar::EntryType::Fifo, Vec::new(), None),
        K::Sparse => (tar::EntryType::GNUSparse, Vec::new(), None),
    };
    h.set_entry_type(entry_type);
    h.set_mode(if entry_type == tar::EntryType::Directory {
        0o755
    } else {
        0o644
    });
    let old = h.as_old_mut();
    old.name[..name.len()].copy_from_slice(name.as_bytes());
    if let Some(t) = link {
        old.linkname[..t.len()].copy_from_slice(t.as_bytes());
    }
    if entry_type == tar::EntryType::GNUSparse {
        // A sparse header's real size, which the parser reads first.
        h.as_gnu_mut().unwrap().realsize = *b"00000000000\0";
    }
    h.set_size(data.len() as u64);
    h.set_cksum();
    (h, data)
}

/// The uncompressed tar of `rows`, end-of-archive blocks included.
fn tar_of(rows: Vec<Row>) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (h, data) in rows {
        builder.append(&h, &data[..]).unwrap();
    }
    builder.into_inner().unwrap()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

/// A snapshot every reader loads.
fn snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah-test".into(),
        config_hash: "abc".into(),
    });
    crate::own_base::with_own_base(snap)
}

fn snapshot_member() -> Row {
    member(
        "T/inspection-snapshot.json",
        K::File(serde_json::to_vec(&snapshot()).unwrap()),
    )
}

fn top() -> Row {
    member("T/", K::Dir)
}

/// The limits every row uses unless it sets its own: small enough to
/// cross with a crafted archive, large enough for the snapshot.
const SMALL: ArchiveLimits = ArchiveLimits {
    stream_bytes: 1 << 20,
    members: 8,
    member_bytes: 64 * 1024,
};

/// One crafted archive and the limits it is read under.
struct Case {
    name: String,
    gz: Vec<u8>,
    limits: ArchiveLimits,
}

/// `offending` before the snapshot and after it, both below `T/misc/`.
fn placed(name: &str, offending: impl Fn() -> Vec<Row>, limits: ArchiveLimits) -> Vec<Case> {
    let before = [vec![top()], offending(), vec![snapshot_member()]].concat();
    let after = [vec![top(), snapshot_member()], offending()].concat();
    vec![
        Case {
            name: format!("{name}, before the snapshot"),
            gz: gzip(&tar_of(before)),
            limits,
        },
        Case {
            name: format!("{name}, after the snapshot"),
            gz: gzip(&tar_of(after)),
            limits,
        },
    ]
}

/// One archive with its members as given.
fn fixed(name: &str, rows: Vec<Row>) -> Case {
    Case {
        name: name.into(),
        gz: gzip(&tar_of(rows)),
        limits: SMALL,
    }
}

/// A PAX record line, its length prefix included.
fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let body = format!(" {key}={value}\n");
    let mut len = body.len() + 1;
    while format!("{len}{body}").len() != len {
        len += 1;
    }
    format!("{len}{body}").into_bytes()
}

/// A PAX `size` record of `size` over a ustar size of 0, at `T/misc/big`.
fn pax_size_override(size: u64) -> Vec<Row> {
    let record = pax_record("size", &size.to_string());
    let mut pax = tar::Header::new_ustar();
    pax.set_entry_type(tar::EntryType::XHeader);
    pax.set_path("T/misc/PaxHeaders/big").unwrap();
    pax.set_size(record.len() as u64);
    pax.set_cksum();
    let mut target = tar::Header::new_ustar();
    target.set_entry_type(tar::EntryType::Regular);
    target.set_path("T/misc/big").unwrap();
    target.set_size(0);
    target.set_cksum();
    let data = vec![0; size.div_ceil(512) as usize * 512];
    vec![(pax, record), (target, data)]
}

/// A GNU long-name record of `len` bytes, then the member it names.
fn long_name(len: usize) -> Vec<Row> {
    let mut name = vec![b'a'; len];
    name.push(0);
    let mut ln = tar::Header::new_gnu();
    ln.set_entry_type(tar::EntryType::GNULongName);
    ln.set_path("././@LongLink").unwrap();
    ln.set_size(name.len() as u64);
    ln.set_cksum();
    vec![(ln, name), member("T/misc/x", K::File(Vec::new()))]
}

/// Varied bytes, so a compressed copy has data to corrupt.
fn varied(len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i * 7919 % 251) as u8).collect()
}

/// The uncompressed length of `gz`.
fn tar_len(gz: &[u8]) -> u64 {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut out)
        .unwrap();
    out.len() as u64
}

/// Which class of refusal a row expects from the shared reader.
type Expect = fn(&ArchiveError) -> bool;

/// Every refusal row, with the reference refusal's expected class.
fn refusal_rows() -> Vec<(Case, Expect)> {
    use ArchiveViolation as V;
    fn violation(e: &ArchiveError, want: fn(&ArchiveViolation) -> bool) -> bool {
        matches!(e, ArchiveError::Violation { violation, .. } if want(violation))
    }
    fn limit(e: &ArchiveError, want: LimitKind) -> bool {
        matches!(e, ArchiveError::Limit { kind, .. } if *kind == want)
    }
    let top_dir: Expect = |e| {
        violation(e, |v| {
            matches!(v, V::NoTopDirectory | V::OutsideTopDirectory(_))
        })
    };
    let traversal: Expect =
        |e| violation(e, |v| matches!(v, V::PathTraversal(_) | V::AbsolutePath(_)));
    let outside_zones: Expect = |e| violation(e, |v| matches!(v, V::LinkOutsideZones(_)));
    let ancestor: Expect = |e| violation(e, |v| matches!(v, V::AncestorNotDirectory { .. }));
    let duplicate: Expect = |e| {
        violation(e, |v| {
            matches!(v, V::DuplicatePath(_) | V::TypeReplacement { .. })
        })
    };
    let snapshot_rule: Expect = |e| {
        violation(e, |v| {
            matches!(
                v,
                V::SnapshotMissing
                    | V::SnapshotNotRegular
                    | V::DuplicatePath(_)
                    | V::LinkOutsideZones(_)
            )
        })
    };
    let special: Expect = |e| {
        violation(e, |v| {
            matches!(v, V::SpecialFileType { .. } | V::Hardlink(_))
        })
    };
    let member_limit: Expect = |e| limit(e, LimitKind::Member);
    let count_limit: Expect = |e| limit(e, LimitKind::Members);
    let stream_limit: Expect = |e| limit(e, LimitKind::Stream);
    let malformed: Expect = |e| matches!(e, ArchiveError::Malformed { .. });

    let file = |name: &str| member(name, K::File(b"x".to_vec()));
    let mut rows: Vec<(Case, Expect)> = vec![
        (fixed("no member", Vec::new()), top_dir),
        (
            fixed(
                "two top directories",
                vec![top(), snapshot_member(), file("U/x")],
            ),
            top_dir,
        ),
        (
            fixed(
                "a regular file at the top level",
                vec![top(), snapshot_member(), file("x")],
            ),
            top_dir,
        ),
        (
            fixed("T/../x", vec![top(), snapshot_member(), file("T/../x")]),
            traversal,
        ),
        (
            fixed("/T/x", vec![top(), snapshot_member(), file("/T/x")]),
            traversal,
        ),
        (
            fixed(
                "a link with no target",
                vec![
                    top(),
                    snapshot_member(),
                    member("T/base-links/l", K::Link("")),
                ],
            ),
            malformed,
        ),
        (
            fixed(
                "a link at T/config/etc/x",
                vec![
                    top(),
                    snapshot_member(),
                    member("T/config/etc/x", K::Link("/etc/y")),
                ],
            ),
            outside_zones,
        ),
        (
            fixed(
                "a link at T/unmanaged/opt/myapp/lib",
                vec![
                    top(),
                    snapshot_member(),
                    member("T/unmanaged/opt/myapp/lib", K::Link("/usr/lib64/myapp")),
                ],
            ),
            outside_zones,
        ),
    ];
    let base_link = || member("T/base-links/d", K::Link("/tmp/x"));
    let below_link = || file("T/base-links/d/f");
    let misc_file = || file("T/misc/a");
    let below_file = || file("T/misc/a/b");
    for (name, first, second) in [
        ("a link then a member below it", base_link(), below_link()),
        ("a member then a link above it", below_link(), base_link()),
        ("a file then a member below it", misc_file(), below_file()),
        ("a member then a file above it", below_file(), misc_file()),
    ] {
        rows.push((
            fixed(name, vec![top(), snapshot_member(), first, second]),
            ancestor,
        ));
    }
    let placed_rows: Vec<(Vec<Case>, Expect)> = vec![
        (
            placed(
                "a repeated regular member",
                || vec![file("T/misc/a"), file("T/misc/a")],
                SMALL,
            ),
            duplicate,
        ),
        (
            placed(
                "a repeated directory member",
                || vec![member("T/misc/d/", K::Dir), member("T/misc/d/", K::Dir)],
                SMALL,
            ),
            duplicate,
        ),
        (
            placed(
                "a directory then a regular at one path",
                || vec![member("T/misc/d/", K::Dir), file("T/misc/d")],
                SMALL,
            ),
            duplicate,
        ),
        (
            placed(
                "a sparse member",
                || vec![member("T/misc/s", K::Sparse)],
                SMALL,
            ),
            special,
        ),
        (
            placed(
                "a hardlink",
                || vec![file("T/misc/x"), member("T/misc/h", K::Hard("T/misc/x"))],
                SMALL,
            ),
            special,
        ),
        (
            placed("a FIFO", || vec![member("T/misc/p", K::Fifo)], SMALL),
            special,
        ),
        (
            placed(
                "one member over the member limit",
                || {
                    vec![member(
                        "T/misc/big",
                        K::File(vec![7; SMALL.member_bytes as usize + 1]),
                    )]
                },
                SMALL,
            ),
            member_limit,
        ),
        (
            placed(
                "one member over the count",
                || {
                    (0..SMALL.members - 1)
                        .map(|i| file(&format!("T/misc/f{i}")))
                        .collect()
                },
                SMALL,
            ),
            count_limit,
        ),
        (
            placed(
                "a PAX size override",
                || pax_size_override(SMALL.member_bytes + 1),
                SMALL,
            ),
            member_limit,
        ),
        (
            // A member limit above the record, so the stream limit decides.
            placed(
                "GNU long-name records past the stream",
                || long_name(2 * SMALL.stream_bytes as usize),
                ArchiveLimits {
                    member_bytes: 4 * SMALL.stream_bytes,
                    ..SMALL
                },
            ),
            stream_limit,
        ),
        (
            placed(
                "a GNU long-name record over the member size",
                || long_name(SMALL.member_bytes as usize),
                SMALL,
            ),
            member_limit,
        ),
    ];
    for (cases, expect) in placed_rows {
        rows.extend(cases.into_iter().map(|c| (c, expect)));
    }
    // One byte over the stream: each placement's own length, less one.
    for mut case in placed(
        "one byte over the stream",
        || vec![member("T/misc/data", K::File(vec![1; 3000]))],
        SMALL,
    ) {
        case.limits.stream_bytes = tar_len(&case.gz) - 1;
        rows.push((case, stream_limit));
    }

    // Malformed: one good archive, damaged three ways.
    let good = tar_of(vec![
        top(),
        snapshot_member(),
        member("T/misc/data", K::File(varied(20_000))),
    ]);
    let mut corrupt = gzip(&good);
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0xff;
    let truncated = gzip(&good[..good.len() - 1024 - 8_000]);
    let mut bad_sum = good.clone();
    // The second header's checksum field.
    bad_sum[512 + 148] ^= 0x01;
    // Cut at a member boundary: no end-of-archive marker, or half of one.
    let body = &good[..good.len() - 1024];
    for (name, gz) in [
        ("corrupt gzip", corrupt),
        ("a truncated tar", truncated),
        ("a header with a bad checksum", gzip(&bad_sum)),
        ("no end-of-archive marker", gzip(body)),
        (
            "one zero block of the end-of-archive marker",
            gzip(&good[..good.len() - 512]),
        ),
    ] {
        rows.push((
            Case {
                name: name.into(),
                gz,
                limits: SMALL,
            },
            malformed,
        ));
    }

    // Extension records: a PAX header is a member of the count, PAX sparse
    // records are a sparse member, a PAX body must parse, and a record's
    // own name passes the component checks.
    let pax = |own: &str, body: Vec<u8>| {
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(tar::EntryType::XHeader);
        h.as_old_mut().name[..own.len()].copy_from_slice(own.as_bytes());
        h.set_size(body.len() as u64);
        h.set_cksum();
        (h, body)
    };
    let described = || file("T/misc/p");
    let over_count = (0..SMALL.members - 3)
        .map(|i| file(&format!("T/misc/f{i}")))
        .chain([pax("T/PaxHeaders/p", pax_record("mtime", "1")), described()])
        .collect::<Vec<_>>();
    let sparse = [
        pax_record("GNU.sparse.major", "1"),
        pax_record("GNU.sparse.realsize", "1000000000000"),
    ]
    .concat();
    for (name, extra, expect) in [
        (
            "a PAX header one member over the count",
            over_count,
            count_limit,
        ),
        (
            "a PAX sparse member",
            vec![pax("T/PaxHeaders/p", sparse), described()],
            special,
        ),
        (
            "a malformed PAX header",
            vec![pax("T/PaxHeaders/p", b"garbage\n".to_vec()), described()],
            malformed,
        ),
        (
            "an absolute PAX header name",
            vec![
                pax("/T/PaxHeaders/p", pax_record("mtime", "1")),
                described(),
            ],
            traversal,
        ),
    ] {
        rows.push((
            fixed(name, [vec![top(), snapshot_member()], extra].concat()),
            expect,
        ));
    }

    // A second gzip member: past the stream limit, and with a bad CRC.
    let first = gzip(&tar_of(vec![top(), snapshot_member()]));
    let past_stream = [first.clone(), gzip(&vec![0; SMALL.stream_bytes as usize])].concat();
    let mut bad_crc = [first, gzip(&varied(4096))].concat();
    let crc = bad_crc.len() - 8;
    bad_crc[crc] ^= 0xff;
    for (name, gz, expect) in [
        (
            "an appended gzip member past the stream",
            past_stream,
            stream_limit,
        ),
        ("an appended gzip member with a bad CRC", bad_crc, malformed),
    ] {
        rows.push((
            Case {
                name: name.into(),
                gz,
                limits: SMALL,
            },
            expect,
        ));
    }

    // The snapshot rule, at the snapshot's own path.
    for (name, extra) in [
        ("no snapshot", vec![file("T/misc/a")]),
        (
            "a directory at the snapshot name",
            vec![member("T/inspection-snapshot.json/", K::Dir)],
        ),
        (
            "a second snapshot",
            vec![snapshot_member(), snapshot_member()],
        ),
        (
            "a snapshot that is a link",
            vec![member("T/inspection-snapshot.json", K::Link("/etc/passwd"))],
        ),
    ] {
        rows.push((fixed(name, [vec![top()], extra].concat()), snapshot_rule));
    }
    rows
}

/// What an accepted archive's export and payload read must carry out of
/// it, given the snapshot whose included rows select those members.
#[derive(Default)]
struct Carried {
    /// The snapshot the export and the payload read are given; the empty
    /// one ([`snapshot`]) when `None`.
    snap: Option<InspectionSnapshot>,
    /// Each path the export writes, below its directory, and what it is.
    exported: Vec<(&'static str, Exported)>,
    /// The bytes of each payload the payload read holds, stored in a file
    /// named by their digest.
    held: Vec<&'static [u8]>,
    /// The bytes of each payload the payload read must not hold.
    not_held: Vec<&'static [u8]>,
    /// Each path below the top directory that build's context holds, and
    /// its bytes.
    in_context: Vec<(&'static str, &'static [u8])>,
    /// Each path below the top directory that neither the export nor
    /// build's context holds.
    absent: Vec<&'static str>,
}

/// One member the export writes.
enum Exported {
    Link(&'static str),
    File(&'static [u8]),
}

/// The SHA-256 of `bytes` in lowercase hex: a payload's key.
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A snapshot every reader loads, with `items` as its unmanaged rows and
/// each of `base_links` a directory the base holds as a link, so a row
/// below one is staged under `base-links/`.
fn snapshot_with(
    items: Vec<inspectah_core::types::nonrpm::UnmanagedFile>,
    base_links: &[&str],
) -> InspectionSnapshot {
    use inspectah_core::baseline::{BasePath, BaselineData};
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::nonrpm::UnmanagedFileSection;
    let mut snap = snapshot();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items,
        ..Default::default()
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:test".into(),
        packages: Default::default(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: base_links
            .iter()
            .map(|dir| {
                (
                    Destination::new(dir).unwrap(),
                    BasePath::DirectoryLink {
                        target: format!("/usr/share{dir}"),
                    },
                )
            })
            .collect(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    });
    crate::own_base::with_own_base(snap)
}

/// An included unmanaged row: a link to `link`, or a file whose bytes are
/// `data`.
fn row(
    path: &str,
    link: Option<&str>,
    data: &[u8],
) -> inspectah_core::types::nonrpm::UnmanagedFile {
    use inspectah_core::types::finding::Disposition;
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile};
    match link {
        Some(target) => UnmanagedFile {
            path: path.into(),
            file_type: FileType::Symlink,
            link_target: target.into(),
            disposition: Disposition::included(),
            ..Default::default()
        },
        None => UnmanagedFile {
            path: path.into(),
            size: data.len() as u64,
            file_type: FileType::DataFile,
            content_hash: digest(data),
            disposition: Disposition::included(),
            ..Default::default()
        },
    }
}

/// Each accepted archive, with its limits, and what its export and
/// payload read must carry out of it.
fn accepted_rows() -> Vec<(Case, Carried)> {
    const PAYLOAD: &[u8] = b"payload bytes\n";
    const LINKED: &[u8] = b"under a base link\n";
    let base = || vec![top(), snapshot_member()];
    let carried_snap = snapshot_with(
        vec![
            row(
                "/usr/local/bin/pm2",
                Some("../lib/node_modules/pm2/bin/pm2"),
                b"",
            ),
            row("/opt/myapp/lib", Some("/usr/lib64/myapp"), b""),
            row("/opt/myapp/conf.bin", None, LINKED),
            row("/opt/app/current", Some("/opt/app/v2"), b""),
            row("/opt/app/data.bin", None, PAYLOAD),
        ],
        &["/usr/local/bin", "/opt/myapp"],
    );
    let carried_member = member(
        "T/inspection-snapshot.json",
        K::File(serde_json::to_vec(&carried_snap).unwrap()),
    );
    let mut carried = fixed(
        "links and payloads under the link zones",
        vec![
            top(),
            carried_member,
            member(
                "T/base-links/usr/local/bin/pm2",
                K::Link("../lib/node_modules/pm2/bin/pm2"),
            ),
            member("T/base-links/opt/myapp/lib", K::Link("/usr/lib64/myapp")),
            member("T/base-links/opt/myapp/conf.bin", K::File(LINKED.to_vec())),
            member("T/base-links/b", K::Link("../../../x")),
            member("T/base-links/x", K::Link("/etc/y")),
            member("T/unmanaged/opt/app/data.bin", K::File(PAYLOAD.to_vec())),
        ],
    );
    // The top directory, the snapshot and six members.
    carried.limits.members = 16;
    let mut rows = vec![
        (
            carried,
            Carried {
                snap: Some(carried_snap),
                exported: vec![
                    (
                        "base-links/usr/local/bin/pm2",
                        Exported::Link("../lib/node_modules/pm2/bin/pm2"),
                    ),
                    (
                        "base-links/opt/myapp/lib",
                        Exported::Link("/usr/lib64/myapp"),
                    ),
                    ("base-links/opt/myapp/conf.bin", Exported::File(LINKED)),
                    ("unmanaged/opt/app/data.bin", Exported::File(PAYLOAD)),
                ],
                held: vec![LINKED, PAYLOAD],
                ..Carried::default()
            },
        ),
        (
            fixed(
                "T/a/foo..bar",
                [base(), vec![member("T/a/foo..bar", K::File(b"x".to_vec()))]].concat(),
            ),
            Carried::default(),
        ),
        (
            fixed(
                "a macOS repack",
                [
                    vec![
                        member("._T", K::File(b"a".to_vec())),
                        member(".DS_Store", K::File(b"d".to_vec())),
                    ],
                    base(),
                    vec![member("T/._data", K::File(b"x".to_vec()))],
                ]
                .concat(),
            ),
            Carried::default(),
        ),
        (
            fixed(
                "exactly the member size",
                [
                    base(),
                    vec![member(
                        "T/misc/big",
                        K::File(vec![7; SMALL.member_bytes as usize]),
                    )],
                ]
                .concat(),
            ),
            Carried::default(),
        ),
        (
            fixed(
                "exactly the member count",
                [
                    base(),
                    (0..SMALL.members - 2)
                        .map(|i| member(&format!("T/misc/f{i}"), K::File(Vec::new())))
                        .collect(),
                ]
                .concat(),
            ),
            Carried::default(),
        ),
    ];
    let mut exact_stream = fixed(
        "exactly the stream length",
        [base(), vec![member("T/misc/data", K::File(vec![1; 3000]))]].concat(),
    );
    exact_stream.limits.stream_bytes = tar_len(&exact_stream.gz);
    rows.push((exact_stream, Carried::default()));

    // A macOS repack below the top directory: the AppleDouble and Finder
    // members are skipped, a same-named host file is kept.
    const APPLE_DOUBLE: &[u8] = b"\x00\x05\x16\x07\x00\x02\x00\x00ATTR";
    const DS_STORE: &[u8] = b"\x00\x00\x00\x01Bud1finder";
    const HOST_DOT_UNDERSCORE: &[u8] = b"a host file named ._y\n";
    const TMPFILES: &[u8] = b"d /run/x\n";
    let repack_snap = snapshot_with(
        vec![
            row("/opt/app/._x", None, APPLE_DOUBLE),
            row("/opt/app/._y", None, HOST_DOT_UNDERSCORE),
        ],
        &[],
    );
    let mut repack = fixed(
        "a macOS repack below the top directory",
        vec![
            top(),
            member(
                "T/inspection-snapshot.json",
                K::File(serde_json::to_vec(&repack_snap).unwrap()),
            ),
            member("T/config/etc/tmpfiles.d/x.conf", K::File(TMPFILES.to_vec())),
            member(
                "T/config/etc/tmpfiles.d/._x.conf",
                K::File(APPLE_DOUBLE.to_vec()),
            ),
            member("T/config/etc/.DS_Store", K::File(DS_STORE.to_vec())),
            member("T/unmanaged/opt/app/._x", K::File(APPLE_DOUBLE.to_vec())),
            member(
                "T/unmanaged/opt/app/._y",
                K::File(HOST_DOT_UNDERSCORE.to_vec()),
            ),
        ],
    );
    repack.limits.members = 16;
    rows.push((
        repack,
        Carried {
            snap: Some(repack_snap),
            exported: vec![("unmanaged/opt/app/._y", Exported::File(HOST_DOT_UNDERSCORE))],
            held: vec![HOST_DOT_UNDERSCORE],
            not_held: vec![APPLE_DOUBLE],
            in_context: vec![
                ("config/etc/tmpfiles.d/x.conf", TMPFILES),
                ("unmanaged/opt/app/._y", HOST_DOT_UNDERSCORE),
            ],
            absent: vec![
                "config/etc/tmpfiles.d/._x.conf",
                "config/etc/.DS_Store",
                "unmanaged/opt/app/._x",
            ],
        },
    ));
    rows
}

/// What one reader made of an archive: `Ok` or its refusal's text.
type Outcome = Result<(), String>;

/// How the payload read's refusal text starts when it is a warning.
const INPUT_REFUSED: &str = "input refused: ";

/// How it starts when it is an error, which only a limit may be.
const LIMIT_ERROR: &str = "limit error: ";

/// Every reader's outcome on one archive, and what the export and the
/// payload read left behind.
struct Readings {
    /// Each reader's outcome, by name.
    outcomes: Vec<(&'static str, Outcome)>,
    /// The export's directory.
    export: tempfile::TempDir,
    /// The payload read's store, and its directory.
    store: PayloadStore,
    store_dir: tempfile::TempDir,
    /// Build's extracted context.
    context: inspectah_pipeline::staging::StagingDir,
}

/// Each reader on `path`, the export and the payload read given `snap`.
/// A refine reader that fails with anything but `ArchiveSafety` fails the
/// test here: an archive refusal is a 400, so a refusal with the right
/// text in another variant is still the wrong answer.
fn every_reader(
    case: &str,
    path: &Path,
    limits: &ArchiveLimits,
    snap: &InspectionSnapshot,
) -> Readings {
    let refine_load = match from_tarball_with_limits(path, limits) {
        Ok(_) => Ok(()),
        Err(RefineError::ArchiveSafety(m)) => Err(m),
        Err(other) => panic!("{case}: refine load failed with {other:?}, not ArchiveSafety"),
    };

    let export = tempfile::tempdir().unwrap();
    let refine_export = match extract_payload_dirs_with_limits(
        path,
        snap,
        &VerifiedUploads::new(),
        export.path(),
        limits,
    ) {
        Ok(()) => Ok(()),
        Err(RefineError::ArchiveSafety(m)) => Err(m),
        Err(other) => panic!("{case}: refine export failed with {other:?}, not ArchiveSafety"),
    };

    let aggregate_load = fleet_input::load_snapshot(path, limits)
        .map(|_| ())
        .map_err(|e| inspectah_pipeline::archive::error_text(&e));

    let store_dir = tempfile::tempdir().unwrap();
    let mut store = PayloadStore::new(store_dir.path().to_path_buf());
    let aggregate_payloads = match store.read_input_with_limits(path, snap, "host", limits) {
        Ok(warnings) => match warnings.as_slice() {
            [] => Ok(()),
            [PayloadWarning::InputRefused { reason, .. }] => {
                Err(format!("{INPUT_REFUSED}{reason}"))
            }
            other => Err(format!("unexpected warnings: {other:?}")),
        },
        Err(e @ ArchiveError::Limit { .. }) => Err(format!("{LIMIT_ERROR}{e}")),
        Err(other) => Err(format!("an error that is not a limit: {other}")),
    };

    let staging = inspectah_pipeline::staging::StagingDir::new().unwrap();
    let build = inspectah_pipeline::build::extract_context(path, limits, &staging)
        .map_err(|e| inspectah_pipeline::archive::error_text(&e));

    Readings {
        outcomes: vec![
            ("refine load", refine_load),
            ("refine export", refine_export),
            ("aggregate snapshot", aggregate_load),
            ("aggregate payloads", aggregate_payloads),
            ("build", build),
        ],
        export,
        store,
        store_dir,
        context: staging,
    }
}

/// The shared reader's own outcome on `path`.
fn reference(path: &Path, limits: &ArchiveLimits) -> Result<(), ArchiveError> {
    read_archive(path, limits, |_| Ok::<(), ArchiveError>(()))
}

#[test]
fn every_reader_refuses_alike() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan-web01.tar.gz");
    for (case, expect) in refusal_rows() {
        std::fs::write(&path, &case.gz).unwrap();
        let refusal = match reference(&path, &case.limits) {
            Ok(()) => panic!("{}: the reader accepted it", case.name),
            Err(e) => e,
        };
        assert!(
            expect(&refusal),
            "{}: the reader refused it as {refusal}",
            case.name
        );
        let want = refusal.to_string();
        let is_limit = matches!(refusal, ArchiveError::Limit { .. });
        let readings = every_reader(&case.name, &path, &case.limits, &snapshot());
        for (reader, outcome) in readings.outcomes {
            let text = match outcome {
                Ok(()) => panic!("{}: {reader} accepted it", case.name),
                Err(text) => text,
            };
            assert!(
                text.contains(&want),
                "{}: {reader} refused it as {text:?}, not {want:?}",
                case.name
            );
            if reader == "aggregate payloads" {
                let form = if is_limit { LIMIT_ERROR } else { INPUT_REFUSED };
                assert!(
                    text.starts_with(form),
                    "{}: the payload read gave {text:?}",
                    case.name
                );
            }
        }
    }

    for (case, carried) in accepted_rows() {
        std::fs::write(&path, &case.gz).unwrap();
        reference(&path, &case.limits)
            .unwrap_or_else(|e| panic!("{}: the reader refused it: {e}", case.name));
        let snap = carried.snap.unwrap_or_else(snapshot);
        let readings = every_reader(&case.name, &path, &case.limits, &snap);
        for (reader, outcome) in &readings.outcomes {
            if let Err(text) = outcome {
                panic!("{}: {reader} refused it: {text}", case.name);
            }
        }
        for (rel, want) in &carried.exported {
            let on_disk = readings.export.path().join(rel);
            match want {
                Exported::Link(target) => assert_eq!(
                    std::fs::read_link(&on_disk)
                        .unwrap_or_else(|e| panic!("{}: {rel} is not a link: {e}", case.name)),
                    Path::new(target),
                    "{}: {rel}",
                    case.name
                ),
                Exported::File(bytes) => {
                    let meta = std::fs::symlink_metadata(&on_disk)
                        .unwrap_or_else(|e| panic!("{}: {rel} is missing: {e}", case.name));
                    assert!(meta.is_file(), "{}: {rel} is a regular file", case.name);
                    assert_eq!(
                        std::fs::read(&on_disk).unwrap(),
                        *bytes,
                        "{}: {rel}",
                        case.name
                    );
                }
            }
        }
        for bytes in &carried.held {
            let key = digest(bytes);
            assert!(
                readings.store.holds(&key),
                "{}: the payload read holds {key}",
                case.name
            );
            let stored = std::fs::read(readings.store_dir.path().join(&key))
                .unwrap_or_else(|e| panic!("{}: the store has no file {key}: {e}", case.name));
            assert_eq!(stored, *bytes, "{}: the store's file {key}", case.name);
        }
        for bytes in &carried.not_held {
            let key = digest(bytes);
            assert!(
                !readings.store.holds(&key),
                "{}: the payload read holds {key}",
                case.name
            );
        }
        for (rel, bytes) in &carried.in_context {
            let on_disk = readings.context.path().join(rel);
            assert_eq!(
                std::fs::read(&on_disk)
                    .unwrap_or_else(|e| panic!("{}: build has no {rel}: {e}", case.name)),
                *bytes,
                "{}: build's {rel}",
                case.name
            );
        }
        for rel in &carried.absent {
            for (reader, root) in [
                ("refine export", readings.export.path()),
                ("build", readings.context.path()),
            ] {
                assert!(
                    std::fs::symlink_metadata(root.join(rel)).is_err(),
                    "{}: {reader} wrote {rel}",
                    case.name
                );
            }
        }
    }
}
