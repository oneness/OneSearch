//! Fixtures shared by unit tests.
//!
//! Several tests need "a throwaway Git checkout with these files staged". The
//! command scaffolding that does it was copied into every one of them, which hid
//! each test's actual subject under four lines of `Command`. One helper, so the
//! setup says what it means and a change to how a fixture is made is one edit.

use std::path::Path;
use std::process::Command;

/// Run `git` in `root` with `args`, failing the test if it does not succeed.
///
/// A failed `git` means the fixture is wrong, which should fail loudly rather
/// than leave a test measuring an empty repository.
pub(crate) fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .status()
        .expect("git is installed");
    assert!(
        status.success(),
        "git {args:?} failed in {}",
        root.display()
    );
}

/// Initialise a repository at `root` and stage `files` with `git add`.
///
/// Files must already exist on disk; this only creates the repository and
/// stages them, which is all a fixture needs before `git ls-files` sees them.
pub(crate) fn repo_with(root: &Path, files: &[&str]) {
    git(root, &["init", "-q"]);
    if !files.is_empty() {
        let mut args = vec!["add"];
        args.extend_from_slice(files);
        git(root, &args);
    }
}
