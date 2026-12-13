//! Runs the tests of the HTML report's script, `assets/report.js`, under
//! Node's built-in test runner, so `cargo test` runs them, and with it the
//! pre-commit hook and CI. Node is already needed to build the web UI.

use std::path::Path;
use std::process::Command;

/// The script's tests, run with `node --test`.
const REPORT_JS_TESTS: &str = "tests/js/report_filter.test.mjs";

#[test]
fn report_js_tests_pass() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join(REPORT_JS_TESTS);
    let output = Command::new("node")
        .arg("--test")
        .arg(&tests)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "could not run `node --test {}`: {e}; the report.js tests need Node on PATH",
                tests.display()
            )
        });
    assert!(
        output.status.success(),
        "`node --test {}` failed ({}):\n{}\n{}",
        tests.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
