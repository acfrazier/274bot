use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use super::mirror_head;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "274bot-plan-tests-{}-{label}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create tempdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn mirror_head_uses_staged_git_head_only_without_git_metadata() {
    let dir = TempDir::new("staged");
    let valid = "a60809082bc9f8fbdaa00c7b1a1d3fd6134c18fe";

    assert!(mirror_head(dir.path()).is_err());

    fs::write(dir.path().join(".git-head"), "not-a-sha\n").expect("write invalid");
    assert!(mirror_head(dir.path()).is_err());

    fs::write(dir.path().join(".git-head"), format!("{valid}\n")).expect("write valid");
    assert_eq!(mirror_head(dir.path()).expect("staged head"), valid);

    fs::create_dir(dir.path().join(".git")).expect("create broken .git");
    assert!(mirror_head(dir.path()).is_err());
}

#[test]
fn mirror_head_prefers_live_git_commit_over_staged_file() {
    let dir = TempDir::new("live");
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-q"]);
    fs::write(dir.path().join("f.txt"), "hello\n").expect("write file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);

    fs::write(
        dir.path().join(".git-head"),
        "0000000000000000000000000000000000000000\n",
    )
    .expect("write decoy");

    let head = mirror_head(dir.path()).expect("git head");
    assert_ne!(head, "0000000000000000000000000000000000000000");
    assert_eq!(head.len(), 40);
}
