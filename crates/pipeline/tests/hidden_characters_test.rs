//! Host values with hidden characters reach an instruction unchanged,
//! under a note that shows them escaped.
//!
//! A bidirectional control or an invisible format character in a package
//! name or a path makes a Containerfile line read differently from what
//! it runs. The renderer does not refuse or alter the value, because the
//! image has to get what the host has. It writes the instruction as it is
//! and puts a `# NOTE:` line directly above it naming each affected word
//! in `\u{...}` form, and the scan adds a warning saying the same. Each
//! row poisons one field that reaches an instruction, for every character
//! in [`HIDDEN`], renders the whole file and checks: the instruction
//! lines are the ones the raw value gives, byte for byte; a note sits
//! directly above the instruction, naming the escaped value, and there is
//! one note for each instruction that carries the value;
//! and no comment line holds the raw character. Values that need a joiner
//! get no note. The text surfaces escape the same characters: the
//! Markdown audit report and the HTML report's visible text in `\u{...}`
//! form, a config diff keeping its lines. The kickstart `/etc/hosts` and
//! `sshkey` lines get the same note as an instruction.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::nonrpm::{
    NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
};
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_core::types::users::UserGroupSection;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::warnings::Warning;
use inspectah_core::util::METHOD_PYTHON_VENV;
use inspectah_pipeline::render::audit::render_audit;
use inspectah_pipeline::render::containerfile::{hidden_character_warnings, render_containerfile};
use inspectah_pipeline::render::kickstart::render_kickstart;
use inspectah_pipeline::render::report::render_report;
use inspectah_pipeline::render::users::{
    render_blueprint_toml, render_kickstart as render_users_kickstart,
};

/// The start of the note the renderer writes above an affected
/// instruction.
const NOTE: &str = "# NOTE: the instruction below holds hidden characters, shown escaped: ";

/// A sample of what the comment escaper escapes and an instruction can
/// carry: a bidi override, an isolate, a direction mark, the zero-width
/// space, the byte-order mark, the soft hyphen and the Arabic letter mark.
const HIDDEN: &[char] = &[
    '\u{202e}', '\u{2066}', '\u{200f}', '\u{200b}', '\u{feff}', '\u{ad}', '\u{61c}',
];

/// Text that needs a joiner, which the escaper leaves alone: a Persian
/// word with a non-joiner and an emoji ZWJ sequence.
const JOINER_TEXTS: &[&str] = &[
    "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
    "\u{1f469}\u{200d}\u{1f4bb}",
];

/// One poisoned field that reaches an instruction.
struct Row {
    field: &'static str,
    /// The snapshot with `v` in the field.
    snapshot: fn(&str) -> InspectionSnapshot,
    /// The instruction's lines as the raw value gives them, first line
    /// first; the note goes directly above the first.
    instruction: fn(&str) -> Vec<String>,
    /// The word the note names, as it stands in the instruction.
    word: fn(&str) -> String,
    /// How many instructions in the file carry the value: each gets its
    /// own note and its own warning.
    instructions: usize,
}

fn with_package(name: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: name.into(),
            version: "1.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::included(),
            source_repo: "appstream".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

fn with_venv(path: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: path.into(),
            name: "app".into(),
            method: METHOD_PYTHON_VENV.into(),
            confidence: "high".into(),
            manifest_files: [("requirements.txt".to_string(), "{}".to_string())]
                .into_iter()
                .collect(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

fn with_unmanaged(path: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            path: path.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

const ROWS: &[Row] = &[
    Row {
        field: "package name in the install RUN",
        snapshot: |v| with_package(&format!("vim{v}")),
        instruction: |v| vec!["RUN dnf install -y \\".into(), format!("    vim{v} \\")],
        word: |v| format!("vim{v}"),
        instructions: 1,
    },
    Row {
        field: "venv path in the pip RUN",
        snapshot: |v| with_venv(&format!("opt/my app{v}")),
        instruction: |v| {
            vec![
                format!("RUN python3 -m venv '/opt/my app{v}' \\"),
                format!(
                    "    && '/opt/my app{v}'/bin/pip install -r '/tmp/my app{v}-requirements.txt' \\"
                ),
                format!("    && rm '/tmp/my app{v}-requirements.txt'"),
            ]
        },
        word: |v| format!("'/opt/my app{v}'"),
        // The manifest COPY names the requirements file too.
        instructions: 2,
    },
    Row {
        field: "unmanaged file path in its COPY",
        snapshot: |v| with_unmanaged(&format!("/opt/tool{v}")),
        instruction: |v| vec![format!("COPY unmanaged/opt/tool{v} /opt/tool{v}")],
        word: |v| format!("unmanaged/opt/tool{v}"),
        instructions: 1,
    },
];

/// Why `output` fails row `row` for the value `v`, or `None`.
fn failure(row: &Row, output: &str, v: &str, c: char) -> Option<String> {
    let lines: Vec<&str> = output.split('\n').collect();
    let expected = (row.instruction)(v);
    let Some(start) = lines
        .windows(expected.len())
        .position(|w| w.iter().zip(&expected).all(|(a, b)| a == b))
    else {
        return Some(format!(
            "the instruction is not in the file byte for byte: {expected:?}"
        ));
    };
    let note = start.checked_sub(1).map(|i| lines[i]).unwrap_or_default();
    let escaped = (row.word)(v).replace(c, &c.escape_unicode().to_string());
    if !note.starts_with(NOTE) || !note[NOTE.len()..].contains(&escaped) {
        return Some(format!(
            "the line above the instruction is not a note naming {escaped:?}: {note:?}"
        ));
    }
    let notes = lines.iter().filter(|l| l.starts_with(NOTE)).count();
    if notes != row.instructions {
        return Some(format!("{notes} notes, not {}", row.instructions));
    }
    lines
        .iter()
        .find(|l| l.trim_start().starts_with('#') && l.contains(c))
        .map(|l| format!("a comment holds the raw character: {l:?}"))
}

/// Every row, every hidden character: the instruction is unchanged and
/// one note above it names the escaped value.
#[test]
fn an_instruction_with_hidden_characters_is_kept_and_noted() {
    let mut failures = Vec::new();
    for row in ROWS {
        for &c in HIDDEN {
            let v = c.to_string();
            let output = render_containerfile(&(row.snapshot)(&v), None, None);
            if let Some(why) = failure(row, &output, &v, c) {
                failures.push(format!("{} ({c:?}): {why}\n{output}", row.field));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A plain value, or one that needs a joiner, renders its instruction
/// with no note.
#[test]
fn an_instruction_without_hidden_characters_gets_no_note() {
    let mut failures = Vec::new();
    for row in ROWS {
        for v in std::iter::once("").chain(JOINER_TEXTS.iter().copied()) {
            let output = render_containerfile(&(row.snapshot)(v), None, None);
            let lines: Vec<&str> = output.split('\n').collect();
            let expected = (row.instruction)(v);
            if !lines
                .windows(expected.len())
                .any(|w| w.iter().zip(&expected).all(|(a, b)| a == b))
            {
                failures.push(format!(
                    "{} ({v:?}): instruction missing\n{output}",
                    row.field
                ));
            }
            if output.contains("# NOTE: the instruction below holds hidden") {
                failures.push(format!("{} ({v:?}): a note\n{output}", row.field));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// The scan warns once per affected instruction, naming the escaped
/// value as a scan-time observation, and not at all when no instruction
/// is affected.
#[test]
fn the_scan_warns_about_an_instruction_with_hidden_characters() {
    for row in ROWS {
        for &c in HIDDEN {
            let v = c.to_string();
            let escaped = (row.word)(&v).replace(c, &c.escape_unicode().to_string());
            let warnings = hidden_character_warnings(&(row.snapshot)(&v));
            assert_eq!(
                warnings.len(),
                row.instructions,
                "{} ({c:?}): {warnings:?}",
                row.field
            );
            assert!(
                warnings.iter().any(|w| w.message.contains(&escaped)),
                "{} ({c:?}): no warning names {escaped:?}: {warnings:?}",
                row.field
            );
            assert!(
                !warnings.iter().any(|w| w.message.contains(c)),
                "{} ({c:?}): a warning holds the raw character",
                row.field
            );
            // Refine can exclude or change the instruction after the
            // scan, so the warning reports what the scan saw.
            assert!(
                warnings
                    .iter()
                    .all(|w| w.message.starts_with("At scan time, ")),
                "{} ({c:?}): a warning is not a scan-time observation: {warnings:?}",
                row.field
            );
        }
        for v in JOINER_TEXTS {
            let warnings = hidden_character_warnings(&(row.snapshot)(v));
            assert!(warnings.is_empty(), "{} ({v:?}): {warnings:?}", row.field);
        }
    }
}

/// `finish_scan`, the scan's last snapshot pass, adds the warning to the
/// snapshot the report and refine read.
#[test]
fn finish_scan_adds_the_hidden_character_warning() {
    let mut snap = with_venv("opt/app\u{202e}");
    inspectah_pipeline::orchestrate::finish_scan(&mut snap, &MockExecutor::new());
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.message.contains("'/opt/app\\u{202e}'")),
        "{:?}",
        snap.warnings
    );
}

// ---------------------------------------------------------------------------
// Markdown audit report
// ---------------------------------------------------------------------------

fn with_warning(message: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.warnings = vec![Warning {
        inspector: "test".into(),
        message: message.into(),
        ..Default::default()
    }];
    snap
}

fn with_unowned_config(path: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::Other,
            content: "x=1\n".into(),
            rpm_va_flags: None,
            package: None,
            diff_against_rpm: None,
            disposition: Disposition::included(),
            variant_selection: Default::default(),
            aggregate: None,
            shadowed_by: None,
        }],
        withheld: Vec::new(),
    });
    snap
}

fn with_left_out_package(name: &str) -> InspectionSnapshot {
    let mut snap = with_package(name);
    if let Some(rpm) = snap.rpm.as_mut() {
        rpm.packages_added[0].disposition = Disposition::excluded();
    }
    snap
}

fn with_modified_config(diff: &str) -> InspectionSnapshot {
    let mut snap = with_unowned_config("/etc/app.conf");
    if let Some(config) = snap.config.as_mut() {
        config.files[0].kind = ConfigFileKind::RpmOwnedModified;
        config.files[0].package = Some("app".into());
        config.files[0].diff_against_rpm = Some(diff.into());
    }
    snap
}

/// A modified file's diff, two lines, the second holding `v`.
fn diff_with(v: &str) -> String {
    format!("-x=1\n+x={v}")
}

/// A field, and the snapshot with a value in it.
type SnapshotRow = (&'static str, fn(&str) -> InspectionSnapshot);

/// A host value the audit report shows as text, one field per row.
const AUDIT_ROWS: &[SnapshotRow] = &[
    ("warning message", |v| with_warning(&format!("odd {v}"))),
    ("unowned config path", |v| {
        with_unowned_config(&format!("/etc/app{v}.conf"))
    }),
    ("added package name", |v| with_package(&format!("vim{v}"))),
    ("left-out package name", |v| {
        with_left_out_package(&format!("vim{v}"))
    }),
    ("modified config diff", |v| {
        with_modified_config(&diff_with(v))
    }),
];

/// The audit report shows every hidden character in `\u{...}` form and
/// never raw, and keeps the joiners as they are.
#[test]
fn the_audit_report_shows_hidden_characters_escaped() {
    let mut failures = Vec::new();
    for (field, snapshot) in AUDIT_ROWS {
        for &c in HIDDEN {
            let v = format!("a{c}b");
            let output = render_audit(&snapshot(&v), &VerifiedUploads::new());
            let escaped = format!("a{}b", c.escape_unicode());
            if !output.contains(&escaped) {
                failures.push(format!("{field} ({c:?}): no {escaped:?}\n{output}"));
            }
            if output.contains(c) {
                failures.push(format!("{field} ({c:?}): the raw character\n{output}"));
            }
        }
        for text in JOINER_TEXTS {
            let output = render_audit(&snapshot(text), &VerifiedUploads::new());
            if !output.contains(text) {
                failures.push(format!(
                    "{field} ({text:?}): the joiner text changed\n{output}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// A modified file's diff keeps its lines: only the hidden character in
/// it is escaped, not the newline between them.
#[test]
fn the_audit_report_keeps_a_diff_on_its_lines() {
    let output = render_audit(
        &with_modified_config(&diff_with("a\u{202e}b")),
        &VerifiedUploads::new(),
    );
    assert!(
        output.contains("```diff\n-x=1\n+x=a\\u{202e}b\n```"),
        "{output}"
    );
}

// ---------------------------------------------------------------------------
// HTML report visible text
// ---------------------------------------------------------------------------

/// The report page without its `<style>` and `<script>` blocks: the
/// markup a reader sees, attributes included.
fn visible_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let next = ["<style", "<script"]
            .iter()
            .filter_map(|open| rest.find(open).map(|i| (i, *open)))
            .min();
        let Some((start, open)) = next else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..start]);
        let close = format!("</{}>", &open[1..]);
        let end = rest[start..].find(&close).expect("the block closes") + close.len();
        rest = &rest[start + end..];
    }
}

/// A host value the HTML report shows in a table cell, one field per row.
const REPORT_ROWS: &[SnapshotRow] = &[
    ("package name", |v| with_package(&format!("vim{v}"))),
    ("config file path", |v| {
        with_unowned_config(&format!("/etc/app{v}.conf"))
    }),
    ("warning message", |v| with_warning(&format!("odd {v}"))),
];

/// The HTML report's visible text shows every hidden character in
/// `\u{...}` form and never raw, and keeps the joiners as they are.
#[test]
fn the_html_report_shows_hidden_characters_escaped() {
    let ctx = RenderContext { target: None };
    let mut failures = Vec::new();
    for (field, snapshot) in REPORT_ROWS {
        for &c in HIDDEN {
            let v = format!("a{c}b");
            let page = visible_html(&render_report(&snapshot(&v), &ctx));
            let escaped = format!("a{}b", c.escape_unicode());
            if !page.contains(&escaped) {
                failures.push(format!("{field} ({c:?}): no {escaped:?}"));
            }
            if page.contains(c) {
                failures.push(format!("{field} ({c:?}): the raw character"));
            }
        }
        for text in JOINER_TEXTS {
            let page = visible_html(&render_report(&snapshot(text), &ctx));
            if !page.contains(text) {
                failures.push(format!("{field} ({text:?}): the joiner text changed"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------
// HTML report filter data
// ---------------------------------------------------------------------------

/// The JSON the HTML report embeds for its table filter.
fn filter_data(html: &str) -> &str {
    const OPEN: &str = r#"<script type="application/json" id="report-filter-data">"#;
    let start = html.find(OPEN).expect("the report embeds filter data") + OPEN.len();
    let len = html[start..].find("</script>").expect("the script ends");
    &html[start..start + len]
}

/// The report's embedded JSON holds no hidden character raw, writes it
/// `\uXXXX`, and decodes to the package name the snapshot holds.
#[test]
fn the_report_filter_data_holds_hidden_characters_escaped() {
    for &c in HIDDEN {
        let name = format!("vim{c}");
        let html = render_report(&with_package(&name), &RenderContext { target: None });
        let json = filter_data(&html);
        assert!(!json.contains(c), "{c:?}: raw in the page source: {json}");
        let escaped = format!("\\u{:04x}", u32::from(c));
        assert!(json.contains(&escaped), "{c:?}: no {escaped} in {json}");
        let data: serde_json::Value = serde_json::from_str(json).expect("valid JSON");
        assert_eq!(data["packages"][0]["name"], name, "{c:?}: the data changed");
    }
}

// ---------------------------------------------------------------------------
// Blueprint TOML
// ---------------------------------------------------------------------------

fn with_ssh_key(key: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({
            "name": "alice",
            "uid": 1001,
            "gid": 1001,
            "home": "/home/alice",
            "shell": "/bin/bash",
            "include": true,
            "ssh_keys": [key],
        })],
        ..Default::default()
    });
    snap
}

/// The `key` value of the blueprint's first user.
fn blueprint_key(toml_text: &str) -> String {
    let doc: toml::Value = toml::from_str(toml_text).expect("the blueprint parses");
    doc["customizations"]["user"][0]["key"]
        .as_str()
        .expect("a key")
        .to_string()
}

/// The blueprint writes a hidden character in a key as a TOML `\uXXXX`
/// escape, never raw, and the key reads back unchanged; joiner text is
/// written as it is.
#[test]
fn the_blueprint_escapes_hidden_characters_losslessly() {
    for &c in HIDDEN {
        let key = format!("ssh-ed25519 AAAA alice{c}@host");
        let toml_text = render_blueprint_toml(&with_ssh_key(&key));
        let escaped = format!("alice\\u{:04X}@host", u32::from(c));
        assert!(
            !toml_text.contains(c),
            "{c:?}: raw in the blueprint\n{toml_text}"
        );
        assert!(
            toml_text.contains(&escaped),
            "{c:?}: no {escaped}\n{toml_text}"
        );
        assert_eq!(blueprint_key(&toml_text), key, "{c:?}: the key changed");
    }
    for text in JOINER_TEXTS {
        let key = format!("ssh-ed25519 AAAA {text}@host");
        let toml_text = render_blueprint_toml(&with_ssh_key(&key));
        assert!(toml_text.contains(&key), "{text:?}: changed\n{toml_text}");
        assert_eq!(blueprint_key(&toml_text), key, "{text:?}");
    }
}

// ---------------------------------------------------------------------------
// Kickstart lines
// ---------------------------------------------------------------------------

fn with_hosts_line(line: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.network = Some(NetworkSection {
        hosts_additions: vec![line.into()],
        ..Default::default()
    });
    snap
}

/// A kickstart line carrying a host value, and how it is rendered.
struct KickstartRow {
    field: &'static str,
    /// The rendered file with `v` in the field.
    render: fn(&str) -> String,
    /// The line as the raw value gives it.
    line: fn(&str) -> String,
}

const KICKSTART_ROWS: &[KickstartRow] = &[
    KickstartRow {
        field: "/etc/hosts line in the suggestion's %post",
        render: |v| render_kickstart(&with_hosts_line(&format!("10.0.0.5 db{v}.example"))),
        line: |v| format!("printf '%s\\n' '10.0.0.5 db{v}.example' >> /etc/hosts"),
    },
    KickstartRow {
        field: "sshkey line in the users kickstart",
        render: |v| {
            render_users_kickstart(&with_ssh_key(&format!("ssh-ed25519 AAAA alice{v}@host")))
        },
        line: |v| format!("sshkey --username=alice \"ssh-ed25519 AAAA alice{v}@host\""),
    },
];

/// A kickstart line holding a hidden character is written as it is,
/// under one note naming the value escaped; a plain or joiner value gets
/// no note.
#[test]
fn a_kickstart_line_with_hidden_characters_is_kept_and_noted() {
    let mut failures = Vec::new();
    for row in KICKSTART_ROWS {
        for &c in HIDDEN {
            let v = c.to_string();
            let output = (row.render)(&v);
            let lines: Vec<&str> = output.split('\n').collect();
            let expected = (row.line)(&v);
            let Some(at) = lines.iter().position(|l| *l == expected) else {
                failures.push(format!("{} ({c:?}): no {expected:?}\n{output}", row.field));
                continue;
            };
            let note = at.checked_sub(1).map(|i| lines[i]).unwrap_or_default();
            let escaped = c.escape_unicode().to_string();
            if !note.starts_with(NOTE) || !note.contains(&escaped) {
                failures.push(format!(
                    "{} ({c:?}): the line above is not a note naming {escaped:?}: {note:?}",
                    row.field
                ));
            }
            if lines.iter().filter(|l| l.starts_with(NOTE)).count() != 1 {
                failures.push(format!("{} ({c:?}): not one note\n{output}", row.field));
            }
        }
        for v in std::iter::once("").chain(JOINER_TEXTS.iter().copied()) {
            let output = (row.render)(v);
            if !output.split('\n').any(|l| l == (row.line)(v)) {
                failures.push(format!("{} ({v:?}): line missing\n{output}", row.field));
            }
            if output.contains(NOTE) {
                failures.push(format!("{} ({v:?}): a note\n{output}", row.field));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
