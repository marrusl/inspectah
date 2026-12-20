//! Minimal RPM files for tests: a lead, a signature header with one
//! entry, and a main header carrying only the tags
//! [`crate::rpm_header::read_identity`] decodes. Nothing here validates
//! what it is given, so a test can write a header the reader must refuse.
//!
//! Every package these build is made up.

use crate::rpm_header::{RpmIdentity, read_identity};

const LEAD_MAGIC: [u8; 4] = [0xed, 0xab, 0xee, 0xdb];
const HEADER_MAGIC: [u8; 4] = [0x8e, 0xad, 0xe8, 0x01];
const LEAD_NAME_LEN: usize = 66;
const SIGTYPE_HEADERSIG: u16 = 5;
const LEAD_TYPE_BINARY: u16 = 0;
const LEAD_TYPE_SOURCE: u16 = 1;

const TYPE_INT32: u32 = 4;
const TYPE_STRING: u32 = 6;

const TAG_NAME: i32 = 1000;
const TAG_VERSION: i32 = 1001;
const TAG_RELEASE: i32 = 1002;
const TAG_EPOCH: i32 = 1003;
const TAG_ARCH: i32 = 1022;
const TAG_SOURCERPM: i32 = 1044;
const TAG_SOURCEPACKAGE: i32 = 1106;
/// `RPMSIGTAG_SHA256`, a string tag: its 65-byte value leaves the
/// signature store unaligned, so the reader has to skip padding.
const SIGTAG_SHA256: i32 = 273;

/// A test RPM, built with [`TestRpm::new`] and written with
/// [`TestRpm::bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRpm {
    name: String,
    epoch: Option<u32>,
    version: String,
    release: String,
    arch: String,
    source_rpm: Option<String>,
    source_package_marker: bool,
    lead_type: u16,
    payload: Vec<u8>,
}

impl TestRpm {
    /// A binary RPM of `name-version-release.arch` with no epoch, whose
    /// SOURCERPM names the matching source package.
    pub fn new(name: &str, version: &str, release: &str, arch: &str) -> Self {
        Self {
            name: name.into(),
            epoch: None,
            version: version.into(),
            release: release.into(),
            arch: arch.into(),
            source_rpm: Some(format!("{name}-{version}-{release}.src.rpm")),
            source_package_marker: false,
            lead_type: LEAD_TYPE_BINARY,
            payload: Vec::new(),
        }
    }

    /// The same package with an EPOCH tag.
    pub fn epoch(mut self, epoch: u32) -> Self {
        self.epoch = Some(epoch);
        self
    }

    /// The same package as a source RPM: a source lead and no SOURCERPM.
    pub fn source(mut self) -> Self {
        self.lead_type = LEAD_TYPE_SOURCE;
        self.source_rpm = None;
        self
    }

    /// A binary lead with no SOURCERPM tag, which rpm reads as a source
    /// package.
    pub fn without_source_rpm(mut self) -> Self {
        self.source_rpm = None;
        self
    }

    /// The same package with rpm's SOURCEPACKAGE marker added, keeping
    /// the binary lead and SOURCERPM. rpm reads the marker first and calls
    /// the header a source package.
    pub fn source_package_marker(mut self) -> Self {
        self.source_package_marker = true;
        self
    }

    /// Bytes after the header, where a real RPM carries its payload. Two
    /// uploads of one package can differ here.
    pub fn payload(mut self, bytes: &[u8]) -> Self {
        self.payload = bytes.to_vec();
        self
    }

    /// The NEVRA filename rpmbuild would give this package.
    pub fn filename(&self) -> String {
        format!(
            "{}-{}-{}.{}.rpm",
            self.name, self.version, self.release, self.arch
        )
    }

    /// The file.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&LEAD_MAGIC);
        out.extend_from_slice(&[3, 0]);
        out.extend_from_slice(&self.lead_type.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        let mut lead_name = [0u8; LEAD_NAME_LEN];
        let nevr = format!("{}-{}-{}", self.name, self.version, self.release);
        let take = nevr.len().min(LEAD_NAME_LEN - 1);
        lead_name[..take].copy_from_slice(&nevr.as_bytes()[..take]);
        out.extend_from_slice(&lead_name);
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&SIGTYPE_HEADERSIG.to_be_bytes());
        out.extend_from_slice(&[0u8; 16]);

        let digest = format!("{}\0", "0".repeat(64));
        let signature = header(&[(SIGTAG_SHA256, Value::Str(&digest))]);
        out.extend_from_slice(&signature);
        let pad = (8 - signature.len() % 8) % 8;
        out.extend(std::iter::repeat_n(0u8, pad));

        let name = format!("{}\0", self.name);
        let version = format!("{}\0", self.version);
        let release = format!("{}\0", self.release);
        let arch = format!("{}\0", self.arch);
        let source_rpm = self.source_rpm.as_ref().map(|s| format!("{s}\0"));
        let mut entries = vec![
            (TAG_NAME, Value::Str(&name)),
            (TAG_VERSION, Value::Str(&version)),
            (TAG_RELEASE, Value::Str(&release)),
        ];
        if let Some(epoch) = self.epoch {
            entries.push((TAG_EPOCH, Value::Int32(epoch)));
        }
        entries.push((TAG_ARCH, Value::Str(&arch)));
        if let Some(source_rpm) = &source_rpm {
            entries.push((TAG_SOURCERPM, Value::Str(source_rpm)));
        }
        if self.source_package_marker {
            entries.push((TAG_SOURCEPACKAGE, Value::Int32(1)));
        }
        out.extend_from_slice(&header(&entries));
        out.extend_from_slice(&self.payload);
        out
    }

    /// What the reader makes of [`TestRpm::bytes`]; panics when it
    /// refuses them, so build only valid packages with this.
    pub fn identity(&self) -> RpmIdentity {
        read_identity(self.bytes().as_slice()).expect("a valid test RPM")
    }
}

/// The bytes of a binary `name-version-release.arch` RPM with no epoch.
pub fn rpm_bytes(name: &str, version: &str, release: &str, arch: &str) -> Vec<u8> {
    TestRpm::new(name, version, release, arch).bytes()
}

/// A value in a test header's store. A string carries its own NUL, so a
/// test can leave it off.
enum Value<'a> {
    Str(&'a str),
    Int32(u32),
}

/// A header: intro, index, store. Store offsets follow entry order, with
/// an INT32 aligned to 4 as rpm aligns it.
fn header(entries: &[(i32, Value<'_>)]) -> Vec<u8> {
    let mut index = Vec::new();
    let mut store: Vec<u8> = Vec::new();
    for (tag, value) in entries {
        let (kind, offset) = match value {
            Value::Str(s) => {
                let offset = store.len();
                store.extend_from_slice(s.as_bytes());
                (TYPE_STRING, offset)
            }
            Value::Int32(n) => {
                while !store.len().is_multiple_of(4) {
                    store.push(0);
                }
                let offset = store.len();
                store.extend_from_slice(&n.to_be_bytes());
                (TYPE_INT32, offset)
            }
        };
        index.extend_from_slice(&tag.to_be_bytes());
        index.extend_from_slice(&kind.to_be_bytes());
        index.extend_from_slice(&(offset as i32).to_be_bytes());
        index.extend_from_slice(&1u32.to_be_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(&HEADER_MAGIC);
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    out.extend_from_slice(&(store.len() as u32).to_be_bytes());
    out.extend_from_slice(&index);
    out.extend_from_slice(&store);
    out
}
