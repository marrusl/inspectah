//! `verify-base.sh`, executed under a stub root (containerfile
//! simplification spec § 11.2).
//!
//! Each case builds a [`VerifyBase`] whose listed directories sit under a
//! temporary root, moves the script's `/etc/os-release` and
//! `/usr/lib/sysusers.d` into that root, and runs it with `bash` and a
//! `PATH` whose first entry holds a stub `getent`, as
//! `selinux_block_shell_test.rs` stubs `semanage`. `readlink` is the
//! host's. The stub logs each call, so a case can assert the script made
//! none: this script has no account section until the account plan lands.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use inspectah_pipeline::render::verify_base::VerifyBase;
use tempfile::TempDir;

const SUMMARY_OK: &str = "verify-base.sh: this base has what the Containerfile relies on.";

/// A RHEL 10.2 `os-release`, with `VERSION_ID` and `ID` set by the case.
fn os_release(id: &str, version_id: &str, pretty: &str) -> String {
    format!(
        "NAME=\"Red Hat Enterprise Linux\"\nID=\"{id}\"\nVERSION_ID=\"{version_id}\"\nPRETTY_NAME=\"{pretty}\"\n"
    )
}

struct StubRoot {
    dir: TempDir,
}

struct Outcome {
    status: i32,
    stdout: String,
    stderr: String,
    getent_calls: String,
}

impl StubRoot {
    fn new(os_release: &str) -> Self {
        let dir = TempDir::new().expect("tempdir");
        for sub in ["etc", "usr/lib/sysusers.d", "bin", "image"] {
            fs::create_dir_all(dir.path().join(sub)).expect("mkdir");
        }
        fs::write(dir.path().join("etc/os-release"), os_release).expect("os-release");
        let log = dir.path().join("getent.log");
        let stub = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 2\n",
            log.display()
        );
        let getent = dir.path().join("bin/getent");
        fs::write(&getent, stub).expect("stub getent");
        fs::set_permissions(&getent, fs::Permissions::from_mode(0o755)).expect("chmod");
        Self { dir }
    }

    /// `rel` under the image root, as the script lists it.
    fn image_path(&self, rel: &str) -> String {
        self.dir
            .path()
            .join("image")
            .join(rel)
            .display()
            .to_string()
    }

    fn mkdir(&self, rel: &str) -> String {
        let path = self.image_path(rel);
        fs::create_dir_all(&path).expect("mkdir");
        path
    }

    fn link(&self, rel: &str, target: &str) -> String {
        let path = self.image_path(rel);
        if let Some(parent) = Path::new(&path).parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        std::os::unix::fs::symlink(target, &path).expect("symlink");
        path
    }

    fn run(&self, verify: &VerifyBase) -> Outcome {
        let root = self.dir.path().display().to_string();
        let script = verify
            .script()
            .replace("/etc/os-release", &format!("{root}/etc/os-release"))
            .replace("/usr/lib/sysusers.d", &format!("{root}/usr/lib/sysusers.d"));
        let file = self.dir.path().join("verify-base.sh");
        fs::write(&file, script).expect("stage the script");
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let out = Command::new("bash")
            .arg(&file)
            .env("PATH", path)
            .output()
            .expect("run bash");
        Outcome {
            status: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            getent_calls: fs::read_to_string(self.dir.path().join("getent.log"))
                .unwrap_or_default(),
        }
    }
}

/// The script checked against RHEL 10.2, listing `dirs`.
fn verify(dirs: &[String]) -> VerifyBase {
    VerifyBase {
        image: "registry.redhat.io/rhel10/rhel-bootc:latest".into(),
        release_name: "Red Hat Enterprise Linux 10.2".into(),
        checked_distribution: "rhel".into(),
        checked_release: "10.2".into(),
        digest: "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870".into(),
        scanned_host: "gateb-a".into(),
        written_directories: dirs.iter().cloned().collect::<BTreeSet<_>>(),
    }
}

#[test]
fn same_release_silent() {
    let root = StubRoot::new(&os_release(
        "rhel",
        "10.2",
        "Red Hat Enterprise Linux 10.2 (Coughlan)",
    ));
    let dirs = vec![root.mkdir("etc/myapp"), root.mkdir("etc/myapp/conf.d")];
    let out = root.run(&verify(&dirs));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert_eq!(out.stdout, format!("{SUMMARY_OK}\n"));
    assert_eq!(out.stderr, "");
    assert_eq!(out.getent_calls, "", "no account section yet");
}

#[test]
fn other_minor_notes() {
    let root = StubRoot::new(&os_release(
        "rhel",
        "10.3",
        "Red Hat Enterprise Linux 10.3 (Coughlan)",
    ));
    let dirs = vec![root.mkdir("etc/myapp")];
    let out = root.run(&verify(&dirs));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(
        out.stdout.contains(
            "verify-base.sh: note: this base is Red Hat Enterprise Linux 10.3 (Coughlan); \
             the Containerfile was checked against RHEL 10.2."
        ),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.ends_with(&format!("{SUMMARY_OK}\n")),
        "{}",
        out.stdout
    );
}

#[test]
fn other_major_notes() {
    let root = StubRoot::new(&os_release(
        "rhel",
        "9.8",
        "Red Hat Enterprise Linux 9.8 (Plow)",
    ));
    let out = root.run(&verify(&[root.mkdir("etc/myapp")]));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(
        out.stdout
            .contains("note: this base is Red Hat Enterprise Linux 9.8")
    );
}

#[test]
fn other_distribution_notes() {
    let root = StubRoot::new(&os_release("centos", "10", "CentOS Stream 10 (Coughlan)"));
    let out = root.run(&verify(&[root.mkdir("etc/myapp")]));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(out.stdout.contains("note: this base is CentOS Stream 10"));
}

#[test]
fn listed_link_fails() {
    let root = StubRoot::new(&os_release(
        "rhel",
        "10.2",
        "Red Hat Enterprise Linux 10.2 (Coughlan)",
    ));
    let real = root.mkdir("usr/share/myapp");
    let link = root.link("etc/myapp", &real);
    let out = root.run(&verify(std::slice::from_ref(&link)));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains(&format!(
            "verify-base.sh: {link} is a symbolic link in this image, to {real}."
        )),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("1 problem(s)"), "{}", out.stderr);
    assert!(!out.stdout.contains(SUMMARY_OK), "{}", out.stdout);
}

#[test]
fn two_problems_both_reported() {
    let root = StubRoot::new(&os_release(
        "rhel",
        "10.2",
        "Red Hat Enterprise Linux 10.2 (Coughlan)",
    ));
    let first = root.link("etc/one", "../usr/share/one");
    let second = root.link("opt/two", "/var/opt/two");
    let fine = root.mkdir("etc/three");
    let out = root.run(&verify(&[first.clone(), second.clone(), fine.clone()]));
    assert_eq!(out.status, 1, "{}", out.stdout);
    for (path, target) in [(&first, "../usr/share/one"), (&second, "/var/opt/two")] {
        assert!(
            out.stderr.contains(&format!(
                "{path} is a symbolic link in this image, to {target}."
            )),
            "{}",
            out.stderr
        );
    }
    assert!(!out.stderr.contains(&fine), "{}", out.stderr);
    assert!(
        out.stderr
            .contains("verify-base.sh: 2 problem(s); see above."),
        "{}",
        out.stderr
    );
}
