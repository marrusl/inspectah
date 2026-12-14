//! The one archive reader (`inspectah_pipeline::archive`): every reader
//! rule, each limit at and one over its value, malformed input, and the
//! snapshot rule. Every archive is built in-test with synthetic names.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use inspectah_pipeline::archive::{
    ArchiveError, ArchiveLimits, ArchiveViolation, LimitAt, LimitKind, Member, extract,
    read_archive, read_snapshot,
};
use inspectah_pipeline::staging::StagingDir;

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

/// A GNU header whose name and link name are written as raw bytes, so a
/// name the `tar` crate would refuse to set (`..`, a leading `/`) can be
/// crafted.
fn raw_header(name: &str, kind: &K) -> Row {
    let mut h = tar::Header::new_gnu();
    let (entry_type, data, link): (tar::EntryType, Vec<u8>, Option<&str>) = match kind {
        K::Dir => (tar::EntryType::Directory, Vec::new(), None),
        K::File(d) => (tar::EntryType::Regular, d.clone(), None),
        K::Link(t) => (tar::EntryType::Symlink, Vec::new(), Some(t)),
        K::Hard(t) => (tar::EntryType::Link, Vec::new(), Some(t)),
        K::Fifo => (tar::EntryType::Fifo, Vec::new(), None),
        K::Sparse => (tar::EntryType::GNUSparse, Vec::new(), None),
    };
    h.set_entry_type(entry_type);
    h.set_mode(if matches!(kind, K::Dir) { 0o755 } else { 0o644 });
    let old = h.as_old_mut();
    old.name[..name.len()].copy_from_slice(name.as_bytes());
    if let Some(t) = link {
        old.linkname[..t.len()].copy_from_slice(t.as_bytes());
    }
    if matches!(kind, K::Sparse) {
        // A sparse header's real size, which the parser reads first.
        h.as_gnu_mut().unwrap().realsize = *b"00000000000\0";
    }
    h.set_size(data.len() as u64);
    h.set_cksum();
    (h, data)
}

fn rows(members: &[(&str, K)]) -> Vec<Row> {
    members.iter().map(|(n, k)| raw_header(n, k)).collect()
}

/// The uncompressed tar of `rows`, end-of-archive blocks included.
fn tar_bytes(rows: Vec<Row>) -> Vec<u8> {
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

/// Write `gz` as `name` in `dir`.
fn write(dir: &Path, name: &str, gz: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, gz).unwrap();
    path
}

/// A tarball of `members` as given.
fn archive(dir: &Path, members: &[(&str, K)]) -> PathBuf {
    write(dir, "scan-web01.tar.gz", &gzip(&tar_bytes(rows(members))))
}

/// `T/`, `T/inspection-snapshot.json`, then `members`.
fn scan(dir: &Path, members: &[(&str, K)]) -> PathBuf {
    let mut all = vec![
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ];
    all.extend_from_slice(members);
    archive(dir, &all)
}

/// Large limits, so only the reader rules decide.
const BIG: ArchiveLimits = ArchiveLimits::SCAN;

/// Every visited member's path and, for a link, its target.
fn visited(
    path: &Path,
    limits: &ArchiveLimits,
) -> Result<Vec<(String, Option<PathBuf>)>, ArchiveError> {
    let mut seen = Vec::new();
    read_archive(path, limits, |m| {
        let target = match &m {
            Member::Symlink { target, .. } => Some(target.to_path_buf()),
            _ => None,
        };
        seen.push((m.rel().as_path().display().to_string(), target));
        Ok::<(), ArchiveError>(())
    })?;
    Ok(seen)
}

fn refusal(path: &Path, limits: &ArchiveLimits) -> ArchiveError {
    match visited(path, limits) {
        Ok(v) => panic!("{} was accepted: {v:?}", path.display()),
        Err(e) => e,
    }
}

fn violation(path: &Path) -> ArchiveViolation {
    match refusal(path, &BIG) {
        ArchiveError::Violation { violation, .. } => violation,
        other => panic!("not a violation: {other}"),
    }
}

#[test]
fn top_directory_rule() {
    let dir = tempfile::tempdir().unwrap();
    let one = scan(dir.path(), &[("T/config/", K::Dir)]);
    visited(&one, &BIG).expect("one top directory");

    let two = scan(dir.path(), &[("U/x", K::File(b"x".to_vec()))]);
    assert!(matches!(violation(&two), ArchiveViolation::OutsideTopDirectory(p) if p == "U/x"));

    let top_file = scan(dir.path(), &[("README", K::File(b"x".to_vec()))]);
    assert!(
        matches!(violation(&top_file), ArchiveViolation::OutsideTopDirectory(p) if p == "README")
    );

    let empty = archive(dir.path(), &[]);
    assert!(matches!(
        violation(&empty),
        ArchiveViolation::NoTopDirectory
    ));

    // A macOS repack: neither member reaches the visitor.
    let repack = archive(
        dir.path(),
        &[
            ("._T", K::File(b"apple".to_vec())),
            ("T/", K::Dir),
            ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
            (".DS_Store", K::File(b"ds".to_vec())),
        ],
    );
    let seen = visited(&repack, &BIG).expect("a macOS repack reads");
    assert_eq!(
        seen.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
        ["inspection-snapshot.json"]
    );
}

#[test]
fn link_zones() {
    let dir = tempfile::tempdir().unwrap();
    let links: [(&str, &str); 4] = [
        (
            "T/base-links/usr/local/bin/pm2",
            "../lib/node_modules/pm2/bin/pm2",
        ),
        ("T/base-links/opt/myapp/lib", "/usr/lib64/myapp"),
        ("T/base-links/x", "/etc/y"),
        ("T/base-links/b", "../../../x"),
    ];
    let members: Vec<(&str, K)> = links.iter().map(|(p, t)| (*p, K::Link(t))).collect();
    let tarball = scan(dir.path(), &members);
    let seen = visited(&tarball, &BIG).expect("links in the zones read");
    for (path, target) in links {
        let rel = path.strip_prefix("T/").unwrap();
        assert!(
            seen.iter()
                .any(|(p, t)| p == rel && t.as_deref() == Some(Path::new(target))),
            "{path} -> {target} reached the visitor unchanged: {seen:?}"
        );
    }
}

#[test]
fn link_outside_zones_is_refused() {
    let names = [
        "T/Containerfile",
        "T/subscription/entitlement",
        "T/subscription/metadata.json",
        "T/config/etc/x",
        "T/repoless-packages/a.rpm",
        "T/aggregate/unmanaged/0123abcd",
        "T/base-links",
        // `unmanaged/` holds no link: the links tar carries them.
        "T/unmanaged/opt/myapp/lib",
        "T/unmanaged/a",
    ];
    for name in names {
        for target in ["inside", "/etc/shadow"] {
            let dir = tempfile::tempdir().unwrap();
            let tarball = scan(dir.path(), &[(name, K::Link(target))]);
            let rel = name.strip_prefix("T/").unwrap();
            assert!(
                matches!(violation(&tarball), ArchiveViolation::LinkOutsideZones(p) if p == rel),
                "{name} -> {target}"
            );
        }
    }
    // The snapshot itself as a link, with no other snapshot.
    let dir = tempfile::tempdir().unwrap();
    let tarball = archive(
        dir.path(),
        &[
            ("T/", K::Dir),
            ("T/inspection-snapshot.json", K::Link("/dev/zero")),
        ],
    );
    assert!(matches!(
        violation(&tarball),
        ArchiveViolation::LinkOutsideZones(p) if p == "inspection-snapshot.json"
    ));
}

#[test]
fn component_checks() {
    let dir = tempfile::tempdir().unwrap();
    let ok = scan(dir.path(), &[("T/a/foo..bar", K::File(b"x".to_vec()))]);
    visited(&ok, &BIG).expect("foo..bar is a name");
    for (name, absolute) in [("T/../x", false), ("T/a/../../x", false), ("/T/x", true)] {
        let tarball = scan(dir.path(), &[(name, K::File(b"x".to_vec()))]);
        let v = violation(&tarball);
        let right = if absolute {
            matches!(v, ArchiveViolation::AbsolutePath(_))
        } else {
            matches!(v, ArchiveViolation::PathTraversal(_))
        };
        assert!(right, "{name}: {v}");
    }
}

#[test]
fn ancestor_consistency() {
    // The upper member, the member below it, and the two names each
    // refusal gives.
    type Pair = (
        (&'static str, K),
        (&'static str, K),
        &'static str,
        &'static str,
    );
    let pairs: [Pair; 2] = [
        (
            ("T/base-links/d", K::Link("/tmp/x")),
            ("T/base-links/d/f", K::File(b"f".to_vec())),
            "base-links/d/f",
            "base-links/d",
        ),
        (
            ("T/config/a", K::File(b"a".to_vec())),
            ("T/config/a/b", K::File(b"b".to_vec())),
            "config/a/b",
            "config/a",
        ),
    ];
    for (upper, lower, path_want, ancestor_want) in pairs {
        for order in [
            [upper.clone(), lower.clone()],
            [lower.clone(), upper.clone()],
        ] {
            let dir = tempfile::tempdir().unwrap();
            let tarball = scan(dir.path(), &order);
            let v = violation(&tarball);
            assert!(
                matches!(&v, ArchiveViolation::AncestorNotDirectory { path, ancestor }
                    if path == path_want && ancestor == ancestor_want),
                "{} then {}: {v}",
                order[0].0,
                order[1].0
            );
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let implied_then_named = scan(
        dir.path(),
        &[
            ("T/config/a/f", K::File(b"f".to_vec())),
            ("T/config/a/", K::Dir),
        ],
    );
    visited(&implied_then_named, &BIG).expect("an implied directory may arrive later");
}

#[test]
fn duplicates() {
    let cases: [(&str, Vec<(&str, K)>); 5] = [
        (
            "repeated regular",
            vec![
                ("T/a", K::File(b"1".to_vec())),
                ("T/a", K::File(b"2".to_vec())),
            ],
        ),
        (
            "repeated directory",
            vec![("T/d/", K::Dir), ("T/d/", K::Dir)],
        ),
        (
            "regular then link",
            vec![
                ("T/base-links/a", K::File(b"1".to_vec())),
                ("T/base-links/a", K::Link("x")),
            ],
        ),
        (
            "directory then regular",
            vec![("T/d/", K::Dir), ("T/d", K::File(b"1".to_vec()))],
        ),
        (
            "two snapshots",
            vec![("T/inspection-snapshot.json", K::File(b"{\"x\":1}".to_vec()))],
        ),
    ];
    for (what, members) in cases {
        let dir = tempfile::tempdir().unwrap();
        let tarball = scan(dir.path(), &members);
        let v = violation(&tarball);
        assert!(
            matches!(
                v,
                ArchiveViolation::DuplicatePath(_) | ArchiveViolation::TypeReplacement { .. }
            ),
            "{what}: {v}"
        );
    }
}

/// The decompressed length of a gzip file, measured with `flate2` alone.
fn decompressed_len(path: &Path) -> u64 {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_end(&mut out)
        .unwrap();
    out.len() as u64
}

fn limit(path: &Path, limits: &ArchiveLimits) -> (LimitKind, u64, LimitAt) {
    match refusal(path, limits) {
        ArchiveError::Limit {
            kind, limit, at, ..
        } => (kind, limit, at),
        other => panic!("not a limit: {other}"),
    }
}

fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let body = format!(" {key}={value}\n");
    let mut len = body.len() + 1;
    while format!("{len}{body}").len() != len {
        len += 1;
    }
    format!("{len}{body}").into_bytes()
}

#[test]
fn limits_table() {
    let dir = tempfile::tempdir().unwrap();
    let small = |stream_bytes, members, member_bytes| ArchiveLimits {
        stream_bytes,
        members,
        member_bytes,
    };

    // Members: the skipped macOS members count.
    let mut at_limit = vec![
        ("._T", K::File(b"a".to_vec())),
        (".DS_Store", K::File(b"d".to_vec())),
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
        ("T/f1", K::File(b"1".to_vec())),
    ];
    let members = archive(dir.path(), &at_limit);
    visited(&members, &small(1 << 20, 5, 1 << 20)).expect("exactly the member count");
    at_limit.push(("T/f2", K::File(b"2".to_vec())));
    let over = archive(dir.path(), &at_limit);
    assert_eq!(
        limit(&over, &small(1 << 20, 5, 1 << 20)),
        (LimitKind::Members, 5, LimitAt::Member("f2".into()))
    );

    // Member size.
    let exact = scan(dir.path(), &[("T/big", K::File(vec![7; 100]))]);
    visited(&exact, &small(1 << 20, 100, 100)).expect("exactly the member size");
    let over = scan(dir.path(), &[("T/big", K::File(vec![7; 101]))]);
    assert_eq!(
        limit(&over, &small(1 << 20, 100, 100)),
        (LimitKind::Member, 100, LimitAt::Member("big".into()))
    );

    // Stream: the archive's whole decompressed length, then one less.
    let tarball = scan(dir.path(), &[("T/data", K::File(vec![1; 3000]))]);
    let len = decompressed_len(&tarball);
    visited(&tarball, &small(len, 100, 1 << 20)).expect("exactly the stream length");
    let (kind, value, _) = limit(&tarball, &small(len - 1, 100, 1 << 20));
    assert_eq!((kind, value), (LimitKind::Stream, len - 1));

    // A PAX `size` record over a ustar size of 0.
    let mut pax = tar::Header::new_ustar();
    pax.set_entry_type(tar::EntryType::XHeader);
    pax.set_path("T/PaxHeaders/big").unwrap();
    let record = pax_record("size", "1000");
    pax.set_size(record.len() as u64);
    pax.set_cksum();
    let mut target = tar::Header::new_ustar();
    target.set_entry_type(tar::EntryType::Regular);
    target.set_path("T/big").unwrap();
    target.set_size(0);
    target.set_cksum();
    let mut all = rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ]);
    all.push((pax, record));
    all.push((target, vec![0; 1024]));
    let pax_tarball = write(dir.path(), "pax.tar.gz", &gzip(&tar_bytes(all)));
    assert_eq!(
        limit(&pax_tarball, &small(1 << 20, 100, 100)),
        (LimitKind::Member, 100, LimitAt::Member("big".into()))
    );

    // GNU long-name records past the stream budget, refused while read.
    const BUDGET: u64 = 64 * 1024;
    let mut long_name = vec![b'a'; 2 * BUDGET as usize];
    long_name.push(0);
    let mut ln = tar::Header::new_gnu();
    ln.set_entry_type(tar::EntryType::GNULongName);
    ln.set_path("././@LongLink").unwrap();
    ln.set_size(long_name.len() as u64);
    ln.set_cksum();
    let mut all = rows(&[("T/", K::Dir)]);
    all.push((ln, long_name));
    all.extend(rows(&[("T/x", K::File(Vec::new()))]));
    let long = write(dir.path(), "long.tar.gz", &gzip(&tar_bytes(all)));
    let (kind, _, at) = limit(&long, &small(BUDGET, 100, 1 << 20));
    assert_eq!(kind, LimitKind::Stream);
    assert!(matches!(at, LimitAt::HeaderAfter(_)), "{at:?}");

    // A sparse member.
    let sparse = scan(dir.path(), &[("T/s", K::Sparse)]);
    let err = refusal(&sparse, &BIG);
    assert!(
        matches!(
            err,
            ArchiveError::Violation {
                violation: ArchiveViolation::SpecialFileType { .. },
                ..
            }
        ),
        "a sparse member refuses: {err}"
    );
}

/// Counts the bytes the current thread holds while a measurement runs,
/// for [`deep_name_storage_is_proportional`]. It is this binary's global
/// allocator, so every test runs on it; outside a measurement it only
/// forwards to the system allocator.
mod peak_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    pub struct PeakAlloc;

    thread_local! {
        static MEASURING: Cell<bool> = const { Cell::new(false) };
        static LIVE: Cell<i64> = const { Cell::new(0) };
        static PEAK: Cell<i64> = const { Cell::new(0) };
    }

    /// Record `delta` bytes on this thread, if it is measuring. `try_with`,
    /// because the allocator also runs while thread locals are torn down.
    fn note(delta: i64) {
        let _ = MEASURING.try_with(|measuring| {
            if measuring.get() {
                let live = LIVE.with(|l| {
                    l.set(l.get() + delta);
                    l.get()
                });
                PEAK.with(|p| p.set(p.get().max(live)));
            }
        });
    }

    // SAFETY: each method forwards to `System` with the caller's own
    // arguments, so `System` upholds the `GlobalAlloc` contract; `note`
    // only touches `const`-initialised thread locals, which never allocate.
    unsafe impl GlobalAlloc for PeakAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: the caller's layout, forwarded unchanged.
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                note(layout.size() as i64);
            }
            p
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: the caller's layout, forwarded unchanged.
            let p = unsafe { System.alloc_zeroed(layout) };
            if !p.is_null() {
                note(layout.size() as i64);
            }
            p
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: `ptr` came from this allocator, which is `System`.
            unsafe { System.dealloc(ptr, layout) };
            note(-(layout.size() as i64));
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: `ptr` came from this allocator, which is `System`.
            let p = unsafe { System.realloc(ptr, layout, new_size) };
            if !p.is_null() {
                note(new_size as i64 - layout.size() as i64);
            }
            p
        }
    }

    /// The most bytes this thread held at once while `f` ran, beyond what
    /// it held when `f` started.
    pub fn peak_during<T>(f: impl FnOnce() -> T) -> (T, u64) {
        LIVE.with(|l| l.set(0));
        PEAK.with(|p| p.set(0));
        MEASURING.with(|m| m.set(true));
        let out = f();
        MEASURING.with(|m| m.set(false));
        (out, PEAK.with(|p| p.get()).max(0) as u64)
    }
}

#[global_allocator]
static ALLOCATOR: peak_alloc::PeakAlloc = peak_alloc::PeakAlloc;

/// A GNU long-name record holding `name`, then the regular member it
/// names, with an empty body.
fn long_named_file(name: &[u8]) -> Vec<Row> {
    let mut body = name.to_vec();
    body.push(0);
    let mut ln = tar::Header::new_gnu();
    ln.set_entry_type(tar::EntryType::GNULongName);
    ln.set_path("././@LongLink").unwrap();
    ln.set_size(body.len() as u64);
    ln.set_cksum();
    let (target, data) = raw_header("T/long", &K::File(Vec::new()));
    vec![(ln, body), (target, data)]
}

/// A member named by a GNU long-name record thousands of directories
/// deep: what the reader keeps to check the ancestor rule grows with the
/// name's length, not with its length times its depth. Review finding:
/// a 14.5 KiB name took about 66 MiB.
#[test]
fn deep_name_storage_is_proportional() {
    /// Directories in the name: about 16 KiB of `d/`.
    const DEPTH: usize = 8192;
    /// The bound the read is held to, measured at about 0.2 MiB with this
    /// name; the quadratic record took about 200 MiB.
    const PEAK_BOUND: u64 = 2 * 1024 * 1024;
    let name = format!("T/{}f", "d/".repeat(DEPTH));
    let mut all = rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ]);
    all.extend(long_named_file(name.as_bytes()));
    let dir = tempfile::tempdir().unwrap();
    let tarball = write(dir.path(), "deep.tar.gz", &gzip(&tar_bytes(all)));
    let (read, peak) = peak_alloc::peak_during(|| visited(&tarball, &BIG));
    let seen = read.expect("a deep name reads");
    assert!(
        seen.iter().any(|(p, _)| p.ends_with("/f")),
        "{}",
        seen.len()
    );
    eprintln!(
        "deep_name_storage_is_proportional: a {} byte name peaked at {peak} bytes",
        name.len()
    );
    assert!(
        peak < PEAK_BOUND,
        "a {} byte name held {peak} bytes at once",
        name.len()
    );
}

/// A gzip file is a series of members, and `tar xzf` reads them all, so
/// the reader does too: a member after the first counts against the
/// stream limit and has its CRC checked. Review finding: a second member
/// past the limit, and one with a bad CRC, were both accepted.
#[test]
fn appended_gzip_members() {
    let dir = tempfile::tempdir().unwrap();
    let first = gzip(&tar_bytes(rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ])));
    let first_len = decompressed_len(&write(dir.path(), "first.tar.gz", &first));
    /// What the appended member holds, in bytes.
    const APPENDED: usize = 4096;
    let limits = ArchiveLimits {
        stream_bytes: first_len + APPENDED as u64,
        ..BIG
    };
    let appended = |len: usize| [first.clone(), gzip(&vec![0; len])].concat();

    let fits = write(dir.path(), "fits.tar.gz", &appended(APPENDED));
    visited(&fits, &limits).expect("an appended member within the stream limit reads");

    let over = write(dir.path(), "over.tar.gz", &appended(APPENDED + 1));
    let (kind, value, _) = limit(&over, &limits);
    assert_eq!((kind, value), (LimitKind::Stream, limits.stream_bytes));

    let mut bad_crc = appended(APPENDED);
    let crc = bad_crc.len() - 8;
    bad_crc[crc] ^= 0xff;
    let bad_crc = write(dir.path(), "bad-crc.tar.gz", &bad_crc);
    let err = refusal(&bad_crc, &limits);
    assert!(matches!(err, ArchiveError::Malformed { .. }), "{err}");
}

/// A tar ends with two zero blocks. EOF at a member boundary before them
/// is a cut archive, not a complete one. Review finding: zero or one zero
/// block was accepted.
#[test]
fn end_marker_is_required() {
    const BLOCK: usize = 512;
    let dir = tempfile::tempdir().unwrap();
    let whole = tar_bytes(rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ]));
    let body = &whole[..whole.len() - 2 * BLOCK];
    assert!(whole[body.len()..].iter().all(|b| *b == 0));

    let complete = write(dir.path(), "complete.tar.gz", &gzip(&whole));
    visited(&complete, &BIG).expect("two zero blocks end the archive");
    let padded = [whole.clone(), vec![0; 8 * BLOCK]].concat();
    let padded = write(dir.path(), "padded.tar.gz", &gzip(&padded));
    visited(&padded, &BIG).expect("zero padding after the end marker reads");

    let one_then_data = [body, &[0; BLOCK][..], &[b'x'; BLOCK][..]].concat();
    for (what, bytes) in [
        ("no zero block", body.to_vec()),
        ("one zero block", [body, &[0; BLOCK][..]].concat()),
        ("one zero block, then data", one_then_data),
        ("half a zero block", [body, &[0; BLOCK / 2][..]].concat()),
        ("an empty tar", Vec::new()),
    ] {
        let path = write(dir.path(), "cut.tar.gz", &gzip(&bytes));
        let err = refusal(&path, &BIG);
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{what}: {err}"
        );
    }
}

/// An extension record (a GNU long name or long link name, or a PAX
/// header) whose own header name is `own`, holding `body`. The name is
/// written as raw bytes, so an absolute one can be crafted.
fn ext(kind: tar::EntryType, own: &str, body: Vec<u8>) -> Row {
    let mut h = if kind == tar::EntryType::XHeader {
        tar::Header::new_ustar()
    } else {
        tar::Header::new_gnu()
    };
    h.set_entry_type(kind);
    h.as_old_mut().name[..own.len()].copy_from_slice(own.as_bytes());
    h.set_size(body.len() as u64);
    h.set_cksum();
    (h, body)
}

/// A GNU long-name record naming `name`, NUL-terminated as GNU tar
/// writes it.
fn long_name_record(name: &str) -> Row {
    let body = [name.as_bytes(), b"\0"].concat();
    ext(tar::EntryType::GNULongName, "././@LongLink", body)
}

/// A GNU long-link record holding `target`, NUL-terminated.
fn long_link_record(target: &str) -> Row {
    let body = [target.as_bytes(), b"\0"].concat();
    ext(tar::EntryType::GNULongLink, "././@LongLink", body)
}

/// A PAX header holding `records`.
fn pax_header(records: &[(&str, &str)]) -> Row {
    let body = records.iter().flat_map(|(k, v)| pax_record(k, v)).collect();
    ext(tar::EntryType::XHeader, "T/PaxHeaders/x", body)
}

/// A PAX `comment` record exactly `len` bytes long.
fn pax_record_of_len(len: usize) -> Vec<u8> {
    let mut value = len.saturating_sub(16);
    loop {
        let record = pax_record("comment", &"c".repeat(value));
        match record.len().cmp(&len) {
            std::cmp::Ordering::Equal => return record,
            std::cmp::Ordering::Less => value += 1,
            std::cmp::Ordering::Greater => value -= 1,
        }
    }
}

/// `T/`, the snapshot, then `rows`, as a tarball named `name`.
fn scan_rows(dir: &Path, name: &str, extra: Vec<Row>) -> PathBuf {
    let mut all = rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
    ]);
    all.extend(extra);
    write(dir, name, &gzip(&tar_bytes(all)))
}

/// The snapshot's name as a limit after it names it.
fn after_snapshot() -> LimitAt {
    LimitAt::HeaderAfter(Some("inspection-snapshot.json".into()))
}

/// Extension records are members of the tar: each counts against the
/// member limit, and each is held to the member size limit before it is
/// read into memory. Review finding: the processed iterator consumed them
/// before any check, so 10,002 records passed as 5,002 members, and a
/// record could exceed the member limit.
#[test]
fn extension_records_are_counted_and_sized() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("T/{}", "n".repeat(150));
    let long_shown = long.strip_prefix("T/").unwrap().to_string();
    let link_target = format!("/{}", "t".repeat(150));
    // Each: the extension record, then the member it describes, and that
    // member's name as a limit names it.
    let cases: Vec<(&str, Vec<Row>, String)> = vec![
        (
            "a PAX header",
            vec![
                pax_header(&[("mtime", "1")]),
                raw_header("T/p", &K::File(Vec::new())),
            ],
            "p".into(),
        ),
        (
            "a long name",
            vec![
                long_name_record(&long),
                raw_header("T/short", &K::File(Vec::new())),
            ],
            long_shown.clone(),
        ),
        (
            "a long link name",
            vec![
                long_link_record(&link_target),
                raw_header("T/base-links/l", &K::Link("short")),
            ],
            "base-links/l".into(),
        ),
    ];
    for (what, extra, shown) in cases {
        let tarball = scan_rows(dir.path(), "ext.tar.gz", extra);
        // The top directory, the snapshot, the record and its member.
        let at = |members| ArchiveLimits { members, ..BIG };
        visited(&tarball, &at(4)).unwrap_or_else(|e| panic!("{what}: four members: {e}"));
        assert_eq!(
            limit(&tarball, &at(3)),
            (LimitKind::Members, 3, LimitAt::Member(shown)),
            "{what}"
        );
        assert_eq!(
            limit(&tarball, &at(2)),
            (LimitKind::Members, 2, after_snapshot()),
            "{what}: the record itself is one too many"
        );
    }

    // Each record kind at exactly the member size, then one byte over.
    const MEMBER_BYTES: u64 = 1024;
    let sized = ArchiveLimits {
        member_bytes: MEMBER_BYTES,
        ..BIG
    };
    let name_of_len = |len: usize| format!("T/{}", "a".repeat(len - 3));
    let target_of_len = |len: usize| format!("/{}", "b".repeat(len - 2));
    type Sized = fn(usize, &dyn Fn(usize) -> String, &dyn Fn(usize) -> String) -> Vec<Row>;
    let kinds: [(&str, Sized); 3] = [
        ("a PAX header", |len, _, _| {
            vec![
                ext(
                    tar::EntryType::XHeader,
                    "T/PaxHeaders/x",
                    pax_record_of_len(len),
                ),
                raw_header("T/p", &K::File(Vec::new())),
            ]
        }),
        ("a long name", |len, name, _| {
            vec![
                long_name_record(&name(len)),
                raw_header("T/short", &K::File(Vec::new())),
            ]
        }),
        ("a long link name", |len, _, target| {
            vec![
                long_link_record(&target(len)),
                raw_header("T/base-links/l", &K::Link("short")),
            ]
        }),
    ];
    for (what, make) in kinds {
        let exact = MEMBER_BYTES as usize;
        let fits = scan_rows(
            dir.path(),
            "fits.tar.gz",
            make(exact, &name_of_len, &target_of_len),
        );
        visited(&fits, &sized).unwrap_or_else(|e| panic!("{what}: exactly the member size: {e}"));
        let over = scan_rows(
            dir.path(),
            "over.tar.gz",
            make(exact + 1, &name_of_len, &target_of_len),
        );
        assert_eq!(
            limit(&over, &sized),
            (LimitKind::Member, MEMBER_BYTES, after_snapshot()),
            "{what}: one byte over"
        );
    }
}

/// An extension record's own header name, and a name it holds, pass the
/// component checks. `././@LongLink`, the name GNU tar gives its records,
/// passes. Review finding: an absolute extension header name passed.
#[test]
fn extension_record_names_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let member = || raw_header("T/p", &K::File(Vec::new()));
    let pax_body = || pax_record("mtime", "1");
    let name_body = || b"T/q\0".to_vec();
    let cases: Vec<(&str, Vec<Row>, bool)> = vec![
        (
            "an absolute PAX header name",
            vec![
                ext(tar::EntryType::XHeader, "/T/PaxHeaders/p", pax_body()),
                member(),
            ],
            true,
        ),
        (
            "a PAX header name with ..",
            vec![
                ext(tar::EntryType::XHeader, "T/../PaxHeaders/p", pax_body()),
                member(),
            ],
            false,
        ),
        (
            "an absolute long-name record name",
            vec![
                ext(tar::EntryType::GNULongName, "/@LongLink", name_body()),
                member(),
            ],
            true,
        ),
        (
            "an absolute long-link record name",
            vec![
                ext(tar::EntryType::GNULongLink, "/@LongLink", b"x\0".to_vec()),
                raw_header("T/base-links/l", &K::Link("short")),
            ],
            true,
        ),
        (
            "an absolute name in a long-name record",
            vec![long_name_record("/etc/x"), member()],
            true,
        ),
        (
            "an absolute name in a PAX path",
            vec![pax_header(&[("path", "/etc/x")]), member()],
            true,
        ),
        (
            "a name with .. in a PAX path",
            vec![pax_header(&[("path", "T/../x")]), member()],
            false,
        ),
    ];
    for (what, extra, absolute) in cases {
        let tarball = scan_rows(dir.path(), "names.tar.gz", extra);
        let v = violation(&tarball);
        let right = if absolute {
            matches!(v, ArchiveViolation::AbsolutePath(_))
        } else {
            matches!(v, ArchiveViolation::PathTraversal(_))
        };
        assert!(right, "{what}: {v}");
    }
}

/// What a PAX header and a long-link record say is what the visitor sees.
#[test]
fn extension_records_name_their_member() {
    let dir = tempfile::tempdir().unwrap();
    let long_target = format!("../{}", "t".repeat(150));
    let tarball = scan_rows(
        dir.path(),
        "named.tar.gz",
        vec![
            pax_header(&[("path", "T/from-pax"), ("mtime", "1.5")]),
            raw_header("T/ignored", &K::File(Vec::new())),
            pax_header(&[("linkpath", "/usr/lib64/pax")]),
            raw_header("T/base-links/a", &K::Link("ignored")),
            long_link_record(&long_target),
            raw_header("T/base-links/b", &K::Link("ignored")),
            pax_header(&[("size", "3")]),
            raw_header("T/sized", &K::File(b"abc".to_vec())),
        ],
    );
    let seen = visited(&tarball, &BIG).expect("the extension records apply");
    let want: [(&str, Option<&str>); 4] = [
        ("from-pax", None),
        ("base-links/a", Some("/usr/lib64/pax")),
        ("base-links/b", Some(long_target.as_str())),
        ("sized", None),
    ];
    for (path, target) in want {
        assert!(
            seen.iter()
                .any(|(p, t)| p == path && t.as_deref() == target.map(Path::new)),
            "{path}: {seen:?}"
        );
    }
}

/// Every PAX record is validated, and the PAX forms of a sparse member
/// are refused before the member is visited, as a `GNUSparse` member is.
/// Review finding: a regular header with `GNU.sparse.*` records passed,
/// and so did a PAX body of `garbage\n`.
#[test]
fn pax_records_are_validated() {
    let dir = tempfile::tempdir().unwrap();
    let member = || raw_header("T/p", &K::File(b"x".to_vec()));
    let raw_pax = |body: &[u8]| ext(tar::EntryType::XHeader, "T/PaxHeaders/p", body.to_vec());

    let sparse: [&[(&str, &str)]; 3] = [
        &[
            ("GNU.sparse.major", "1"),
            ("GNU.sparse.minor", "0"),
            ("GNU.sparse.name", "T/p"),
            ("GNU.sparse.realsize", "1000000000000"),
        ],
        &[
            ("GNU.sparse.size", "1000000000000"),
            ("GNU.sparse.numblocks", "1"),
        ],
        &[("GNU.sparse.map", "0,1")],
    ];
    for records in sparse {
        let tarball = scan_rows(
            dir.path(),
            "sparse.tar.gz",
            vec![pax_header(records), member()],
        );
        let v = violation(&tarball);
        assert!(
            matches!(&v, ArchiveViolation::SpecialFileType { path, kind }
                if path == "T/p" && *kind == "sparse file"),
            "{records:?}: {v}"
        );
    }

    let malformed: [(&str, &[u8]); 9] = [
        ("garbage", b"garbage\n"),
        ("a length past the body", b"99 path=T/x\n"),
        ("a length short of the record", b"5 path=T/x\n"),
        ("no =", b"8 pathx\n"),
        ("no newline", b"12 path=T/x "),
        ("an empty key", b"7 =T/x\n"),
        ("a length that is not a number", b"1x path=T/x\n"),
        ("a size that is not a number", b"12 size=1x\n\n"),
        ("a repeated key", b"12 path=T/a\n12 path=T/b\n"),
    ];
    for (what, body) in malformed {
        let tarball = scan_rows(dir.path(), "pax.tar.gz", vec![raw_pax(body), member()]);
        let err = refusal(&tarball, &BIG);
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{what}: {err}"
        );
    }

    // A PAX `size` under the member limit that disagrees with the header:
    // the header's size places the next header, so the two must agree.
    let tarball = scan_rows(
        dir.path(),
        "size.tar.gz",
        vec![pax_header(&[("size", "2")]), member()],
    );
    let err = refusal(&tarball, &BIG);
    assert!(matches!(err, ArchiveError::Malformed { .. }), "{err}");
}

/// Extension records describe the one member after them: two of a kind,
/// a long name and a PAX path for one member, or records with no member
/// after them are malformed.
#[test]
fn extension_records_describe_one_member() {
    let dir = tempfile::tempdir().unwrap();
    let member = || raw_header("T/p", &K::File(Vec::new()));
    let cases: Vec<(&str, Vec<Row>)> = vec![
        (
            "two long-name records",
            vec![long_name_record("T/a"), long_name_record("T/b"), member()],
        ),
        (
            "two long-link records",
            vec![
                long_link_record("x"),
                long_link_record("y"),
                raw_header("T/base-links/l", &K::Link("short")),
            ],
        ),
        (
            "two PAX headers",
            vec![
                pax_header(&[("mtime", "1")]),
                pax_header(&[("mtime", "2")]),
                member(),
            ],
        ),
        (
            "a long name and a PAX path",
            vec![
                long_name_record("T/a"),
                pax_header(&[("path", "T/b")]),
                member(),
            ],
        ),
        (
            "a long link name and a PAX link path",
            vec![
                long_link_record("x"),
                pax_header(&[("linkpath", "y")]),
                raw_header("T/base-links/l", &K::Link("short")),
            ],
        ),
        (
            "a record with no member after it",
            vec![long_name_record("T/a")],
        ),
    ];
    for (what, extra) in cases {
        let tarball = scan_rows(dir.path(), "one.tar.gz", extra);
        let err = refusal(&tarball, &BIG);
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{what}: {err}"
        );
    }
}

/// A link's target is what `symlink` is given, so a link member with no
/// target, an empty one, or one holding a NUL is malformed, in the shared
/// reader, before any caller writes it. Review finding: each passed the
/// reader and failed later, in refine's export as a 500.
#[test]
fn link_targets_are_whole() {
    let dir = tempfile::tempdir().unwrap();
    let link = || raw_header("T/base-links/l", &K::Link(""));
    let cases: Vec<(&str, Vec<Row>)> = vec![
        ("no target", vec![link()]),
        (
            "an empty PAX link path",
            vec![pax_header(&[("linkpath", "")]), link()],
        ),
        (
            "a NUL in a long-link record",
            vec![
                ext(
                    tar::EntryType::GNULongLink,
                    "././@LongLink",
                    b"/usr/lib\0/x\0".to_vec(),
                ),
                link(),
            ],
        ),
        (
            "a NUL in a PAX link path",
            vec![pax_header(&[("linkpath", "/usr/lib\0/x")]), link()],
        ),
    ];
    for (what, extra) in cases {
        let tarball = scan_rows(dir.path(), "target.tar.gz", extra);
        let err = refusal(&tarball, &BIG);
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{what}: {err}"
        );
        let text = inspectah_pipeline::archive::error_text(&err);
        assert!(text.contains("base-links/l"), "{what}: {text}");
    }
}

#[test]
fn malformed_archives() {
    let dir = tempfile::tempdir().unwrap();
    // Varied bytes, so the deflate stream has data to corrupt.
    let content: Vec<u8> = (0..20_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let good_tar = tar_bytes(rows(&[
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
        ("T/data", K::File(content)),
    ]));
    let good = gzip(&good_tar);

    let mut flipped = good.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 0xff;

    let cut = gzip(&good_tar[..2048 + 512 + 4000]);

    let mut bad_sum = good_tar.clone();
    bad_sum[1536 + 10] ^= 0x01; // the third header's name, after its checksum was set
    let bad_sum = gzip(&bad_sum);

    let mut bad_crc = good.clone();
    let crc = bad_crc.len() - 8;
    bad_crc[crc] ^= 0xff;

    for (what, bytes) in [
        ("flipped deflate byte", flipped),
        ("cut inside a member", cut),
        ("bad header checksum", bad_sum),
        ("bad gzip CRC", bad_crc),
    ] {
        let path = write(dir.path(), "bad.tar.gz", &bytes);
        let err = match visited(&path, &BIG) {
            Ok(v) => panic!("{what} was accepted: {v:?}"),
            Err(e) => e,
        };
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{what}: {err}"
        );
        assert!(err.is_refusal(), "{what}");
    }

    let a_directory = dir.path().join("scan.tar.gz");
    std::fs::create_dir(&a_directory).unwrap();
    let err = refusal(&a_directory, &BIG);
    assert!(matches!(err, ArchiveError::SourceRead { .. }), "{err}");
    assert!(!err.is_refusal());

    let missing = dir.path().join("missing.tar.gz");
    let err = refusal(&missing, &BIG);
    assert!(matches!(err, ArchiveError::Open { .. }), "{err}");
    assert!(!err.is_refusal());
    assert!(
        err.to_string().starts_with("cannot open missing.tar.gz"),
        "{err}"
    );
}

#[test]
fn snapshot_rule() {
    let dir = tempfile::tempdir().unwrap();
    let ok = archive(
        dir.path(),
        &[
            ("T/", K::Dir),
            (
                "T/unmanaged/x/inspection-snapshot.json",
                K::File(b"decoy".to_vec()),
            ),
            (
                "T/inspection-snapshot.json",
                K::File(b"{\"real\":true}".to_vec()),
            ),
        ],
    );
    assert_eq!(read_snapshot(&ok, &BIG).unwrap(), "{\"real\":true}");

    let deep_only = archive(
        dir.path(),
        &[
            ("T/", K::Dir),
            (
                "T/unmanaged/x/inspection-snapshot.json",
                K::File(b"{}".to_vec()),
            ),
        ],
    );
    for err in [
        refusal(&deep_only, &BIG),
        read_snapshot(&deep_only, &BIG).unwrap_err(),
    ] {
        assert!(
            matches!(
                err,
                ArchiveError::Violation {
                    violation: ArchiveViolation::SnapshotMissing,
                    ..
                }
            ),
            "{err}"
        );
    }

    let a_dir = archive(
        dir.path(),
        &[("T/", K::Dir), ("T/inspection-snapshot.json/", K::Dir)],
    );
    for err in [
        refusal(&a_dir, &BIG),
        read_snapshot(&a_dir, &BIG).unwrap_err(),
    ] {
        assert!(
            matches!(
                err,
                ArchiveError::Violation {
                    violation: ArchiveViolation::SnapshotNotRegular,
                    ..
                }
            ),
            "{err}"
        );
    }

    let refused_after = scan(dir.path(), &[("T/h", K::Hard("inspection-snapshot.json"))]);
    let err = read_snapshot(&refused_after, &BIG).unwrap_err();
    assert!(
        matches!(
            err,
            ArchiveError::Violation {
                violation: ArchiveViolation::Hardlink(_),
                ..
            }
        ),
        "{err}"
    );
}

#[test]
fn extract_writes_inert_links() {
    let dir = tempfile::tempdir().unwrap();
    let links = [
        (
            "T/base-links/usr/local/bin/pm2",
            "../lib/node_modules/pm2/bin/pm2",
        ),
        ("T/base-links/opt/myapp/lib", "/usr/lib64/myapp"),
        ("T/base-links/x", "/etc/y"),
        ("T/base-links/b", "../../../x"),
    ];
    let members: Vec<(&str, K)> = links.iter().map(|(p, t)| (*p, K::Link(t))).collect();
    let tarball = scan(dir.path(), &members);
    let root = StagingDir::new().unwrap();
    extract(&tarball, &BIG, &root, |_| true).expect("extracts");
    for (path, target) in links {
        let on_disk = root.path().join(path.strip_prefix("T/").unwrap());
        assert_eq!(
            std::fs::read_link(&on_disk).unwrap(),
            Path::new(target),
            "{path}"
        );
    }
    assert_eq!(
        std::fs::read(root.path().join("inspection-snapshot.json")).unwrap(),
        b"{}"
    );

    // `want` selects what is written, never what is checked.
    let below_link = scan(
        dir.path(),
        &[
            ("T/base-links/d", K::Link("/tmp")),
            ("T/base-links/d/f", K::File(b"f".to_vec())),
        ],
    );
    let root = StagingDir::new().unwrap();
    let err = extract(&below_link, &BIG, &root, |_| false).unwrap_err();
    assert!(
        matches!(
            err,
            ArchiveError::Violation {
                violation: ArchiveViolation::AncestorNotDirectory { .. },
                ..
            }
        ),
        "{err}"
    );
}

/// The first bytes of a macOS AppleDouble file, then some of its header.
fn apple_double(rest: &[u8]) -> Vec<u8> {
    [&[0x00, 0x05, 0x16, 0x07, 0x00, 0x02, 0x00, 0x00][..], rest].concat()
}

/// The first bytes of a Finder `.DS_Store` file, then some of its data.
fn ds_store(rest: &[u8]) -> Vec<u8> {
    [&b"\x00\x00\x00\x01Bud1"[..], rest].concat()
}

/// A visited member's path and, for a regular member, its bytes.
type Seen = (String, Option<Vec<u8>>);

/// Every visited regular member's path and bytes, and every other
/// member's path with `None`.
fn visited_data(path: &Path) -> Result<Vec<Seen>, ArchiveError> {
    let mut seen = Vec::new();
    read_archive(path, &BIG, |m| {
        let rel = m.rel().as_path().display().to_string();
        let bytes = match m {
            Member::Regular { data, .. } => {
                let mut bytes = Vec::new();
                data.read_to_end(&mut bytes).unwrap();
                Some(bytes)
            }
            _ => None,
        };
        seen.push((rel, bytes));
        Ok::<(), ArchiveError>(())
    })?;
    Ok(seen)
}

/// A macOS repack below the top directory: a regular `._*` member that
/// starts with the AppleDouble magic, and a regular `.DS_Store` that
/// starts with the Finder magic, are skipped at any depth. A member with
/// either name and other content, or of another kind, is an ordinary
/// member, its bytes whole.
#[test]
fn macos_metadata_members_are_skipped_at_any_depth() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = scan(
        dir.path(),
        &[
            ("T/._inspection-snapshot.json", K::File(apple_double(b""))),
            (
                "T/config/etc/tmpfiles.d/x.conf",
                K::File(b"d /run/x\n".to_vec()),
            ),
            (
                "T/config/etc/tmpfiles.d/._x.conf",
                K::File(apple_double(b"ATTR")),
            ),
            ("T/config/etc/.DS_Store", K::File(ds_store(b"finder"))),
            ("T/config/etc/._plain", K::File(b"a host file\n".to_vec())),
            ("T/config/etc/._short", K::File(vec![0x00, 0x05])),
            ("T/config/etc/._empty", K::File(Vec::new())),
            (
                "T/config/etc/._late",
                K::File([b"x", &apple_double(b"")[..]].concat()),
            ),
            ("T/unmanaged/opt/.DS_Store", K::File(b"not finder".to_vec())),
            ("T/unmanaged/opt/._dir/", K::Dir),
            ("T/base-links/._link", K::Link("/etc/x")),
            ("T/base-links/.DS_Store", K::Link("/etc/y")),
        ],
    );
    let seen = visited_data(&tarball).expect("a macOS repack reads");
    let want: Vec<Seen> = [
        ("inspection-snapshot.json", Some(b"{}".to_vec())),
        ("config/etc/tmpfiles.d/x.conf", Some(b"d /run/x\n".to_vec())),
        ("config/etc/._plain", Some(b"a host file\n".to_vec())),
        ("config/etc/._short", Some(vec![0x00, 0x05])),
        ("config/etc/._empty", Some(Vec::new())),
        (
            "config/etc/._late",
            Some([b"x", &apple_double(b"")[..]].concat()),
        ),
        ("unmanaged/opt/.DS_Store", Some(b"not finder".to_vec())),
        ("unmanaged/opt/._dir", None),
        ("base-links/._link", None),
        ("base-links/.DS_Store", None),
    ]
    .into_iter()
    .map(|(p, d)| (p.to_string(), d))
    .collect();
    assert_eq!(seen, want);
}

/// A skipped member is checked by every reader rule, counts as a member
/// and counts against the stream limit: it is only not visited.
#[test]
fn skipped_macos_metadata_members_are_still_checked() {
    let dir = tempfile::tempdir().unwrap();
    let small = |stream_bytes, members| ArchiveLimits {
        stream_bytes,
        members,
        member_bytes: 1 << 20,
    };

    let twice = scan(
        dir.path(),
        &[
            ("T/config/._x", K::File(apple_double(b""))),
            ("T/config/._x", K::File(apple_double(b""))),
        ],
    );
    assert!(matches!(
        violation(&twice),
        ArchiveViolation::DuplicatePath(_)
    ));

    let below = scan(
        dir.path(),
        &[
            ("T/config/._x", K::File(apple_double(b""))),
            ("T/config/._x/y", K::File(b"y".to_vec())),
        ],
    );
    assert!(matches!(
        violation(&below),
        ArchiveViolation::AncestorNotDirectory { .. }
    ));

    let mut members = vec![
        ("T/", K::Dir),
        ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
        ("T/config/._x", K::File(apple_double(b""))),
    ];
    let at_limit = archive(dir.path(), &members);
    visited(&at_limit, &small(1 << 20, 3)).expect("exactly the member count");
    members.push(("T/f", K::File(b"f".to_vec())));
    let over = archive(dir.path(), &members);
    assert_eq!(
        limit(&over, &small(1 << 20, 3)),
        (LimitKind::Members, 3, LimitAt::Member("f".into()))
    );

    let big = scan(
        dir.path(),
        &[("T/config/._big", K::File(apple_double(&[1; 3000])))],
    );
    let len = decompressed_len(&big);
    visited(&big, &small(len, 100)).expect("exactly the stream length");
    let (kind, value, _) = limit(&big, &small(len - 1, 100));
    assert_eq!((kind, value), (LimitKind::Stream, len - 1));
}

/// What reading one peek-boundary case gives.
enum Peek {
    /// Accepted, every visited member's path and bytes.
    Read(Vec<Seen>),
    /// Refused as malformed.
    Malformed,
    /// Refused at the stream limit, in this member's data.
    Stream(&'static str),
}

/// The edges of the signature peek: a kept member exactly the magic's
/// length is given back whole, a member cut off before the magic's length
/// is refused as malformed, and a stream limit crossed inside the peek or
/// inside a skipped member's data is refused naming that member.
#[test]
fn macos_metadata_peek_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let head = |member: (&str, K)| {
        tar_bytes(rows(&[
            ("T/", K::Dir),
            ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
            member,
        ]))
    };
    // The top directory's header, then the snapshot's header and block.
    const MEMBER_DATA_AT: usize = 512 * 4;
    let snapshot = || ("inspection-snapshot.json".to_string(), Some(b"{}".to_vec()));
    let kept = |path: &str, bytes: &[u8]| {
        Peek::Read(vec![snapshot(), (path.to_string(), Some(bytes.to_vec()))])
    };
    let near_apple_double = b"\x00\x05\x16\x06".to_vec();
    let near_ds_store = b"\x00\x00\x00\x01Bud2".to_vec();
    let skipped_big = head(("T/config/._big", K::File(apple_double(&[1; 3000]))));

    let cases: Vec<(&str, Vec<u8>, u64, Peek)> = vec![
        (
            "kept ._ member exactly four bytes",
            head(("T/config/._four", K::File(near_apple_double.clone()))),
            BIG.stream_bytes,
            kept("config/._four", &near_apple_double),
        ),
        (
            "kept .DS_Store exactly eight bytes",
            head(("T/config/.DS_Store", K::File(near_ds_store.clone()))),
            BIG.stream_bytes,
            kept("config/.DS_Store", &near_ds_store),
        ),
        (
            "skipped ._ member that is only the magic",
            head(("T/config/._four", K::File(apple_double(b"")[..4].to_vec()))),
            BIG.stream_bytes,
            Peek::Read(vec![snapshot()]),
        ),
        (
            "skipped .DS_Store that is only the magic",
            head(("T/config/.DS_Store", K::File(ds_store(b"")))),
            BIG.stream_bytes,
            Peek::Read(vec![snapshot()]),
        ),
        (
            "._ member cut off inside the peek",
            head(("T/config/._x", K::File(apple_double(b"ATTR"))))[..MEMBER_DATA_AT + 2].to_vec(),
            BIG.stream_bytes,
            Peek::Malformed,
        ),
        (
            ".DS_Store cut off inside the peek",
            head(("T/config/.DS_Store", K::File(ds_store(b"finder"))))[..MEMBER_DATA_AT + 5]
                .to_vec(),
            BIG.stream_bytes,
            Peek::Malformed,
        ),
        (
            "stream limit inside the peek",
            skipped_big.clone(),
            (MEMBER_DATA_AT + 2) as u64,
            Peek::Stream("config/._big"),
        ),
        (
            "stream limit inside skipped data",
            skipped_big,
            (MEMBER_DATA_AT + 1000) as u64,
            Peek::Stream("config/._big"),
        ),
    ];

    for (what, tar, stream_bytes, want) in cases {
        let path = write(dir.path(), "peek.tar.gz", &gzip(&tar));
        let limits = ArchiveLimits {
            stream_bytes,
            ..BIG
        };
        match want {
            Peek::Read(want) => {
                assert_eq!(visited_data(&path).expect(what), want, "{what}");
            }
            Peek::Malformed => {
                let err = refusal(&path, &limits);
                assert!(
                    matches!(err, ArchiveError::Malformed { .. }),
                    "{what}: {err}"
                );
            }
            Peek::Stream(member) => {
                assert_eq!(
                    limit(&path, &limits),
                    (
                        LimitKind::Stream,
                        stream_bytes,
                        LimitAt::Member(member.into())
                    ),
                    "{what}"
                );
            }
        }
    }
}

/// The real-host failure: a scan tarball repacked with macOS `tar` gave
/// `inspectah build` a context holding `etc/tmpfiles.d/._x.conf`, which a
/// directory `COPY` put in the image. Build's extraction leaves it out.
#[test]
fn build_extraction_leaves_out_apple_double_members() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = scan(
        dir.path(),
        &[
            ("T/config/", K::Dir),
            ("T/config/etc/", K::Dir),
            ("T/config/etc/tmpfiles.d/", K::Dir),
            (
                "T/config/etc/tmpfiles.d/x.conf",
                K::File(b"d /run/x\n".to_vec()),
            ),
            (
                "T/config/etc/tmpfiles.d/._x.conf",
                K::File(apple_double(b"ATTR")),
            ),
            ("T/config/etc/tmpfiles.d/.DS_Store", K::File(ds_store(b""))),
            (
                "T/config/etc/tmpfiles.d/._y.conf",
                K::File(b"d /run/y\n".to_vec()),
            ),
        ],
    );
    let staging = StagingDir::new().unwrap();
    inspectah_pipeline::build::extract_context(&tarball, &BIG, &staging).expect("extracts");
    let tmpfiles = staging.path().join("config/etc/tmpfiles.d");
    let mut names: Vec<String> = std::fs::read_dir(&tmpfiles)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["._y.conf", "x.conf"]);
    assert_eq!(
        std::fs::read(tmpfiles.join("._y.conf")).unwrap(),
        b"d /run/y\n"
    );
}

#[test]
fn error_text_escapes_member_names() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = scan(dir.path(), &[("T/config/a\nb\x1bc", K::Fifo)]);
    let text = refusal(&tarball, &BIG).to_string();
    assert!(!text.contains('\n') && !text.contains('\x1b'), "{text:?}");
    assert!(text.contains("a\\nb\\u{1b}c"), "{text}");
    assert!(
        text.starts_with("scan-web01.tar.gz is not an inspectah tarball: "),
        "{text}"
    );
}

/// A malformed numeric header field's cause names the member as the tar
/// header holds it, so `error_text` escapes the control characters in each
/// cause, keeping its one line, and leaves escaped labels as they are.
/// Review finding: a newline and ESC in such a member's name reached
/// refine's CLI error raw.
#[test]
fn error_text_escapes_malformed_header_causes() {
    let dir = tempfile::tempdir().unwrap();
    let name = "T/config/a\nb\x1bc";
    // Each numeric field the reader parses, holding text that is no number.
    for field in ["mode", "size"] {
        let (mut header, data) = raw_header(name, &K::File(Vec::new()));
        let old = header.as_old_mut();
        let bytes = if field == "mode" {
            &mut old.mode[..]
        } else {
            &mut old.size[..]
        };
        bytes.fill(0);
        bytes[..3].copy_from_slice(b"zz\x07");
        header.set_cksum();
        let mut tar = tar_bytes(rows(&[
            ("T/", K::Dir),
            ("T/inspection-snapshot.json", K::File(b"{}".to_vec())),
        ]));
        // Before the end-of-archive blocks, with the bytes as crafted:
        // the builder would reparse the size field.
        let end = tar.len() - 1024;
        let mut member = header.as_bytes().to_vec();
        member.extend_from_slice(&data);
        tar.splice(end..end, member);
        let tarball = write(dir.path(), "scan-web01.tar.gz", &gzip(&tar));
        let err = refusal(&tarball, &BIG);
        assert!(
            matches!(err, ArchiveError::Malformed { .. }),
            "{field}: {err:?}"
        );
        let text = inspectah_pipeline::archive::error_text(&err);
        assert!(
            !text.chars().any(char::is_control),
            "{field}: a control character in {text:?}"
        );
        assert!(text.contains("a\\nb\\u{1b}c"), "{field}: {text}");
        assert!(!text.contains("\\\\"), "{field}: escaped twice: {text}");
        assert!(
            text.starts_with("scan-web01.tar.gz is not a readable gzip-compressed tar archive: "),
            "{field}: {text}"
        );
    }
}

/// A filesystem or decoder failure keeps its cause as the error's
/// `source`, so a library caller can reach the `io::Error` beneath it.
/// Review finding: `Error::source` returned nothing for every variant.
#[test]
fn errors_keep_their_causes() {
    use std::error::Error as _;
    let dir = tempfile::tempdir().unwrap();
    let missing = refusal(&dir.path().join("missing.tar.gz"), &BIG);
    let cause = missing
        .source()
        .and_then(|s| s.downcast_ref::<std::io::Error>())
        .unwrap_or_else(|| panic!("Open keeps its io::Error: {missing:?}"));
    assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
    // Printed with its causes, the cause is said once.
    let text = inspectah_pipeline::archive::error_text(&missing);
    assert!(text.starts_with("cannot open missing.tar.gz: "), "{text}");
    assert_eq!(text.matches(&cause.to_string()).count(), 1, "{text}");

    let corrupt = write(dir.path(), "corrupt.tar.gz", b"not gzip at all");
    let malformed = refusal(&corrupt, &BIG);
    assert!(
        matches!(malformed, ArchiveError::Malformed { .. }) && malformed.source().is_some(),
        "Malformed keeps its cause: {malformed:?}"
    );
}

/// The committed fixture tarballs, below the workspace root.
fn committed_fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut fixtures = vec![root.join("testdata/e2e-fixture.tar.gz")];
    for name in ["app-servers", "db-servers", "web-servers"] {
        fixtures.push(root.join(format!("tests/e2e/fixtures/factor-topology/{name}.tar.gz")));
    }
    fixtures
}

#[test]
fn committed_fixtures_pass_the_reader() {
    for fixture in committed_fixtures() {
        visited(&fixture, &BIG).unwrap_or_else(|e| panic!("{}: {e}", fixture.display()));
        read_snapshot(&fixture, &BIG).unwrap_or_else(|e| panic!("{}: {e}", fixture.display()));
    }
}

/// Every `*.tar.gz` below `dir`.
fn tarballs_below(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            tarballs_below(&path, found);
        } else if path.to_string_lossy().ends_with(".tar.gz") {
            found.push(path);
        }
    }
}

/// Real scan tarballs, kept outside the repository, at the directory
/// `INSPECTAH_REAL_TARBALLS` names. Fails when it finds none.
#[test]
#[ignore = "reads real scan tarballs from INSPECTAH_REAL_TARBALLS"]
fn real_scan_tarballs_pass_the_reader() {
    let dir = std::env::var_os("INSPECTAH_REAL_TARBALLS")
        .expect("INSPECTAH_REAL_TARBALLS names a directory of real scan tarballs");
    let mut found = Vec::new();
    tarballs_below(Path::new(&dir), &mut found);
    assert!(
        !found.is_empty(),
        "no *.tar.gz below {}",
        Path::new(&dir).display()
    );
    let mut failures = Vec::new();
    for tarball in &found {
        let root = StagingDir::new().unwrap();
        let result = visited(tarball, &BIG)
            .map(drop)
            .and_then(|()| extract(tarball, &BIG, &root, |_| true))
            .and_then(|()| read_snapshot(tarball, &BIG).map(drop));
        if let Err(e) = result {
            failures.push(format!("{}: {e}", tarball.display()));
        }
    }
    eprintln!("read {} real scan tarballs", found.len());
    assert!(failures.is_empty(), "{failures:#?}");
}
