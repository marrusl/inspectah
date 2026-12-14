//! Temporary directories an export stages its tree in, or a build
//! extracts one into, that are removed even when the tree holds
//! directories without the owner write bit.
//!
//! A staged directory keeps its recorded mode (spec § 7.4), so a tree can
//! hold `0555` or `0500` directories. Removing what is inside one needs
//! write and search on it, which a non-root owner lacks, and
//! `tempfile::TempDir`'s drop ignores that failure and leaves the tree in
//! the system temp directory.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The bits a directory's owner needs to list, enter and empty it.
const OWNER_RWX: u32 = 0o700;

/// The permission and special bits `chmod` takes.
const MODE_BITS: u32 = 0o7777;

/// A fresh private directory below the system temp directory, removed
/// with [`remove_tree`] when dropped. A failed removal on drop is printed
/// as a warning on stderr; [`StagingDir::close`] returns it instead.
pub struct StagingDir {
    /// The directory, until [`StagingDir::close`] or drop removes it, or
    /// [`StagingDir::keep`] gives it up.
    path: Option<PathBuf>,
}

impl StagingDir {
    /// Create the directory.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            path: Some(tempfile::tempdir()?.keep()),
        })
    }

    /// Create the directory below `parent`, which must exist, so it can
    /// be renamed to a sibling once it is filled: how a build kept with
    /// `--keep-context` extracts beside the directory it keeps.
    pub fn new_in(parent: &Path) -> io::Result<Self> {
        Ok(Self {
            path: Some(tempfile::tempdir_in(parent)?.keep()),
        })
    }

    /// Stop owning the directory and return its path: it is no longer
    /// removed. A caller that renamed it keeps it at the new path.
    pub fn keep(mut self) -> PathBuf {
        self.path
            .take()
            .expect("only close, keep and drop take the path, and each consumes the directory")
    }

    /// The directory's path.
    pub fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("only close, keep and drop take the path, and each consumes the directory")
    }

    /// Remove the directory now, returning the failure rather than
    /// printing it.
    pub fn close(mut self) -> io::Result<()> {
        match self.path.take() {
            Some(path) => remove_tree(&path),
            None => Ok(()),
        }
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Err(e) = remove_tree(&path)
        {
            eprintln!("Warning: cannot remove the temporary directory: {e}");
        }
    }
}

/// Remove `root` and everything below it, first adding owner read, write
/// and search to `root` and to every directory below it, so a directory
/// staged without them can be emptied. A missing `root` is nothing to do.
///
/// Links are not followed: the walk changes only directories, read with
/// `symlink_metadata`, and the removal unlinks a link without touching
/// what it names. `root` must be a tree this process alone writes, as
/// every staging directory is.
pub fn remove_tree(root: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(at(root, "read", e)),
        Ok(_) => {}
    }
    // Parents before children, so each directory is listed after it is
    // made searchable.
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let meta = std::fs::symlink_metadata(&dir).map_err(|e| at(&dir, "read", e))?;
        if !meta.file_type().is_dir() {
            continue;
        }
        let mode = meta.permissions().mode() & MODE_BITS;
        if mode & OWNER_RWX != OWNER_RWX {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode | OWNER_RWX))
                .map_err(|e| at(&dir, "open up", e))?;
        }
        for entry in std::fs::read_dir(&dir).map_err(|e| at(&dir, "list", e))? {
            let entry = entry.map_err(|e| at(&dir, "list", e))?;
            // The entry's own type: a link to a directory is not one.
            if entry
                .file_type()
                .map_err(|e| at(&entry.path(), "read", e))?
                .is_dir()
            {
                pending.push(entry.path());
            }
        }
    }
    std::fs::remove_dir_all(root).map_err(|e| at(root, "remove", e))
}

/// `e`, naming the path and what was being done to it.
fn at(path: &Path, doing: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("cannot {doing} {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Whether this process empties a directory it has no write bit on,
    /// as root does.
    fn writes_into_read_only_directories() -> bool {
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("probe");
        std::fs::create_dir(&probe).unwrap();
        set_mode(&probe, 0o555);
        let writes = std::fs::create_dir(probe.join("child")).is_ok();
        set_mode(&probe, 0o755);
        writes
    }

    /// A `0555` directory holding a file and a `0500` directory, a `0000`
    /// directory holding a file, and a link to a directory outside the
    /// tree: the tree is removed and the link's target is untouched.
    #[test]
    fn removes_restrictive_directories_without_following_links() {
        if writes_into_read_only_directories() {
            eprintln!("skipped: running with root's access, a 0555 directory is writable");
            return;
        }
        let outside = tempfile::tempdir().unwrap();
        set_mode(outside.path(), 0o500);
        let staging = StagingDir::new().unwrap();
        let root = staging.path().to_path_buf();
        let ro = root.join("config/ro");
        std::fs::create_dir_all(ro.join("sealed")).unwrap();
        std::fs::write(ro.join("app.conf"), "x").unwrap();
        std::fs::write(ro.join("sealed/key.conf"), "y").unwrap();
        std::fs::create_dir(root.join("config/none")).unwrap();
        std::fs::write(root.join("config/none/z.conf"), "z").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("config/link")).unwrap();
        set_mode(&ro.join("sealed"), 0o500);
        set_mode(&ro, 0o555);
        set_mode(&root.join("config/none"), 0o000);

        staging.close().expect("the staging tree is removed");

        assert!(!root.exists(), "{} is removed", root.display());
        let outside_mode = std::fs::symlink_metadata(outside.path())
            .unwrap()
            .permissions()
            .mode()
            & MODE_BITS;
        set_mode(outside.path(), 0o700);
        assert_eq!(outside_mode, 0o500, "the link's target keeps its mode");
    }

    #[test]
    fn a_missing_tree_is_nothing_to_remove() {
        let dir = tempfile::tempdir().unwrap();
        remove_tree(&dir.path().join("gone")).expect("nothing to remove");
    }

    /// A directory made with `new_in` is below its parent and removed on
    /// drop; one given up with `keep` stays, under its new name too.
    #[test]
    fn new_in_and_keep() {
        let parent = tempfile::tempdir().unwrap();
        let dropped = StagingDir::new_in(parent.path()).unwrap();
        let dropped_path = dropped.path().to_path_buf();
        assert_eq!(dropped_path.parent(), Some(parent.path()));
        drop(dropped);
        assert!(!dropped_path.exists());

        let staging = StagingDir::new_in(parent.path()).unwrap();
        std::fs::write(staging.path().join("a"), "a").unwrap();
        let renamed = parent.path().join("kept");
        std::fs::rename(staging.path(), &renamed).unwrap();
        let old = staging.keep();
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(renamed.join("a")).unwrap(), "a");
    }

    #[test]
    fn drop_removes_the_tree() {
        let staging = StagingDir::new().unwrap();
        let root = staging.path().to_path_buf();
        std::fs::create_dir(root.join("ro")).unwrap();
        std::fs::write(root.join("ro/a"), "a").unwrap();
        set_mode(&root.join("ro"), 0o500);
        drop(staging);
        assert!(!root.exists(), "{} is removed", root.display());
    }
}
