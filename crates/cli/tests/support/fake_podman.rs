//! A stand-in `podman` for tests that run a build without one.

use std::path::{Path, PathBuf};

/// A `bin` directory under `dir` holding an executable `podman` script
/// with the given body.
#[cfg(unix)]
pub fn fake_podman(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let podman = bin.join("podman");
    std::fs::write(&podman, script).expect("write the fake podman");
    std::fs::set_permissions(&podman, std::fs::Permissions::from_mode(0o755))
        .expect("make the fake podman executable");
    bin
}
