//! `verify-base.sh`, executed under a stub root (containerfile
//! simplification spec § 11.2).
//!
//! Each case builds a [`VerifyBase`] whose listed directories sit under a
//! temporary root, moves the script's `/etc/os-release` and
//! `/usr/lib/sysusers.d` into that root, and runs it with `bash` and a
//! `PATH` whose first entry holds a stub `getent`, as
//! `selinux_block_shell_test.rs` stubs `semanage`. `readlink` is the
//! host's. The stub answers from `db/passwd` and `db/group` in the stub
//! root, by name or by id, exits 2 for an absent key as `getent` does, or
//! exits with the status a case sets; it logs each call, so a case can
//! assert the script made none.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use inspectah_core::types::account_name::AccountName;
use inspectah_pipeline::render::verify_base::{AccountChecks, NumericCheck, VerifyBase};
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
        fs::create_dir_all(dir.path().join("db")).expect("mkdir db");
        for db in ["passwd", "group"] {
            fs::write(dir.path().join("db").join(db), "").expect("db");
        }
        let root = dir.path().display();
        let stub = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{root}/getent.log'\n\
             if [ -e '{root}/getent.status' ]; then exit \"$(cat '{root}/getent.status')\"; fi\n\
             awk -F: -v key=\"$2\" '$1 == key || $3 == key {{ print; found = 1 }} END {{ exit found ? 0 : 2 }}' '{root}/db/'\"$1\"\n"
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

    /// An entry in the image's `passwd` or `group` database.
    fn account(&self, database: &str, account: &str, id: u32) {
        let path = self.dir.path().join("db").join(database);
        let mut text = fs::read_to_string(&path).expect("db");
        text.push_str(&format!("{account}:x:{id}:{id}::/:/sbin/nologin\n"));
        fs::write(path, text).expect("db");
    }

    /// Every `getent` call exits with `status`.
    fn getent_exits(&self, status: i32) {
        fs::write(self.dir.path().join("getent.status"), status.to_string()).expect("status");
    }

    /// A sysusers file the Containerfile copied into the image.
    fn sysusers(&self, file: &str, text: &str) -> String {
        fs::write(self.dir.path().join("usr/lib/sysusers.d").join(file), text).expect("sysusers");
        format!("/usr/lib/sysusers.d/{file}")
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
        account_checks: AccountChecks::default(),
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
    assert_eq!(out.getent_calls, "", "no account section");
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

// ── The id section (§ 7.2, § 11.2) ──────────────────────────────────

/// `appsvc` at 975 in `appgrp`, as § 7.3 writes it.
const APPSVC_CONF: &str = "# appsvc owns files this image carries, and nothing creates it.\n\
# The id is the source host's. Change it here if your data uses another.\n\
u appsvc 975:appgrp \"appsvc\" /var/lib/appsvc\n";

const PROVISIONING_WHERE: &str =
    "the kickstart or blueprint, and the chown lines in the Containerfile";

const DIRECTORY_WHERE: &str =
    "the directory service's id, the chown lines in the Containerfile and migrated-var.conf";

fn account_name(n: &str) -> AccountName {
    AccountName::parse(n).expect("a name")
}

/// A RHEL 10.2 root with no listed directory.
fn rhel_root() -> StubRoot {
    StubRoot::new(&os_release(
        "rhel",
        "10.2",
        "Red Hat Enterprise Linux 10.2 (Coughlan)",
    ))
}

/// The script checking `files` and `numeric`.
fn verify_accounts(files: &[String], numeric: Vec<NumericCheck>) -> VerifyBase {
    let mut verify = verify(&[]);
    verify.account_checks = AccountChecks {
        sysusers_files: files.to_vec(),
        numeric,
    };
    verify
}

fn numeric(
    database: &'static str,
    account: &str,
    id: u32,
    where_to_change: &'static str,
) -> NumericCheck {
    NumericCheck {
        database,
        name: account_name(account),
        id,
        where_to_change,
    }
}

#[test]
fn sysusers_id_held_by_other_name() {
    let root = rhel_root();
    let file = root.sysusers("00-appsvc.conf", APPSVC_CONF);
    root.account("passwd", "other", 975);
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains(
            "verify-base.sh: passwd id 975 belongs to other in this image, but appsvc needs it. \
             Pick a free id in sysusers/00-appsvc.conf, then build again."
        ),
        "{}",
        out.stderr
    );
}

#[test]
fn account_at_other_id() {
    let root = rhel_root();
    let file = root.sysusers("00-appsvc.conf", APPSVC_CONF);
    root.account("passwd", "appsvc", 960);
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr
            .contains("appsvc has passwd id 960 in this image, not 975. Change sysusers/00-appsvc.conf to match"),
        "{}",
        out.stderr
    );
}

#[test]
fn expected_binding() {
    let root = rhel_root();
    let file = root.sysusers("00-appsvc.conf", APPSVC_CONF);
    root.account("passwd", "appsvc", 975);
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(
        out.stdout.ends_with(&format!("{SUMMARY_OK}\n")),
        "{}",
        out.stdout
    );
    assert!(
        out.getent_calls.contains("passwd 975"),
        "{}",
        out.getent_calls
    );
    assert!(
        out.getent_calls.contains("passwd appsvc"),
        "{}",
        out.getent_calls
    );
}

#[test]
fn name_and_id_absent() {
    let root = rhel_root();
    let file = root.sysusers("00-appsvc.conf", APPSVC_CONF);
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert_eq!(out.stderr, "");
}

#[test]
fn dash_id_not_checked() {
    let root = rhel_root();
    let file = root.sysusers(
        "00-appsvc.conf",
        "g appgrp -\nu appsvc -:appgrp \"appsvc\" /var/lib/appsvc\n",
    );
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert_eq!(out.getent_calls, "", "nothing checked for a - id");
}

#[test]
fn numeric_chown_id_held() {
    let root = rhel_root();
    root.account("passwd", "intruder", 1001);
    let out = root.run(&verify_accounts(
        &[],
        vec![
            numeric("passwd", "appuser", 1001, PROVISIONING_WHERE),
            numeric("group", "appgroup", 1001, PROVISIONING_WHERE),
        ],
    ));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains(&format!(
            "passwd id 1001 belongs to intruder in this image, but appuser needs it. Pick a free id in {PROVISIONING_WHERE}, then build again."
        )),
        "{}",
        out.stderr
    );
}

#[test]
fn var_only_directory_id_held() {
    let root = rhel_root();
    root.account("group", "imagegrp", 70002);
    let out = root.run(&verify_accounts(
        &[],
        vec![numeric("group", "dirusers", 70002, DIRECTORY_WHERE)],
    ));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr
            .contains("group id 70002 belongs to imagegrp in this image, but dirusers needs it."),
        "{}",
        out.stderr
    );
}

#[test]
fn var_only_account_absent() {
    let root = rhel_root();
    let out = root.run(&verify_accounts(
        &[],
        vec![numeric("passwd", "diruser", 70002, DIRECTORY_WHERE)],
    ));
    assert_eq!(out.status, 0, "{}", out.stderr);
}

/// A `getent` that fails other than with "absent" stops the build rather
/// than reading as "absent".
#[test]
fn getent_status_1_fails() {
    getent_failure(1);
}

#[test]
fn getent_status_3_fails() {
    getent_failure(3);
}

fn getent_failure(status: i32) {
    let root = rhel_root();
    let file = root.sysusers("00-appsvc.conf", APPSVC_CONF);
    root.getent_exits(status);
    let out = root.run(&verify_accounts(&[file], Vec::new()));
    assert_eq!(out.status, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains(&format!(
            "verify-base.sh: getent passwd 975 failed with status {status}."
        )),
        "{}",
        out.stderr
    );
    assert!(!out.stdout.contains(SUMMARY_OK), "{}", out.stdout);
}
