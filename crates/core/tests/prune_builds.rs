//! `scripts/prune-builds.sh` (`make prune`): deletes the build folders (`target/`) of linked
//! worktrees that are done with them. Each is a 6–19 GB cache that cargo rebuilds if the
//! worktree is used again, and nothing else deletes them.
//!
//! Hermetic: a throwaway git repo in a tempdir, with linked worktrees and small fake build
//! folders. Git reads no global or system config. Nothing outside the tempdir is touched.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Repo {
    dir: tempfile::TempDir,
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What cargo leaves behind: a tagged cache folder with an artifact in it.
fn build_folder(worktree: &Path) -> PathBuf {
    let target = worktree.join("target");
    std::fs::create_dir_all(target.join("debug/deps")).unwrap();
    std::fs::write(
        target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    std::fs::write(target.join("debug/deps/libwork.rlib"), vec![0u8; 8192]).unwrap();
    target
}

/// Backdates everything in a build folder, as if it was last built long ago.
fn age(target: &Path) {
    let out = Command::new("find")
        .arg(target)
        .args(["-exec", "touch", "-t", "202601010000", "{}", "+"])
        .output()
        .unwrap();
    assert!(out.status.success());
}

impl Repo {
    /// The main checkout on build/wingsuit, like the shared one, with main beside it.
    fn new() -> Self {
        let repo = Repo {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(repo.checkout()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.checkout().join(".gitignore"), "/target\n").unwrap();
        repo.git(&["add", ".gitignore"]);
        repo.git(&["commit", "-q", "-m", "init"]);
        repo.git(&["checkout", "-q", "-b", "build/wingsuit"]);
        repo
    }

    fn checkout(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.checkout(), args)
    }

    /// A linked worktree on its own branch, with one commit and a build folder.
    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join("worktrees").join(name);
        let branch = format!("t3/{name}");
        self.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            path.to_str().unwrap(),
            "build/wingsuit",
        ]);
        std::fs::write(path.join(format!("{name}.txt")), "work\n").unwrap();
        git_in(&path, &["add", "."]);
        git_in(&path, &["commit", "-q", "-m", name]);
        build_folder(&path);
        path
    }

    /// Merges a worktree's branch into build/wingsuit, the way a finished thread lands.
    fn land(&self, name: &str) {
        self.git(&["merge", "-q", "--no-ff", "-m", name, &format!("t3/{name}")]);
    }

    /// Runs the real script from the main checkout. `age` sets PRUNE_MIN_AGE_MINUTES.
    fn prune(&self, args: &[&str], age: Option<&str>) -> String {
        let script =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/prune-builds.sh");
        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&script)
            .args(args)
            .current_dir(self.checkout())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env_remove("PRUNE_INTO");
        match age {
            Some(minutes) => cmd.env("PRUNE_MIN_AGE_MINUTES", minutes),
            None => cmd.env_remove("PRUNE_MIN_AGE_MINUTES"),
        };
        let out: Output = cmd.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "prune failed: {text}");
        text
    }
}

#[test]
fn a_landed_clean_idle_worktree_loses_its_build_folder_and_nothing_else() {
    let repo = Repo::new();
    let done = repo.worktree("done");
    repo.land("done");
    let said = repo.prune(&[], Some("0"));
    assert!(!done.join("target").exists(), "{said}");
    // The worktree and its work stay: only the cache goes.
    assert!(done.join("done.txt").exists());
    assert!(repo.git(&["worktree", "list"]).contains("worktrees/done"));
    assert!(
        said.contains("deleted") && said.contains("done/target"),
        "{said}"
    );
}

#[test]
fn unmerged_edited_and_untagged_build_folders_are_kept_and_say_why() {
    let repo = Repo::new();
    let open = repo.worktree("open");
    let edited = repo.worktree("edited");
    repo.land("edited");
    std::fs::write(edited.join("edited.txt"), "half done\n").unwrap();
    let plain = repo.worktree("plain");
    repo.land("plain");
    std::fs::remove_file(plain.join("target/CACHEDIR.TAG")).unwrap();
    let said = repo.prune(&[], Some("0"));
    for (worktree, why) in [
        (&open, "not merged"),
        (&edited, "uncommitted changes"),
        (&plain, "not a cargo build folder"),
    ] {
        assert!(worktree.join("target").exists(), "{why}: {said}");
        assert!(said.contains(why), "{why}: {said}");
    }
}

#[test]
fn the_main_checkout_keeps_its_build_folder() {
    let repo = Repo::new();
    let target = build_folder(&repo.checkout());
    age(&target);
    let said = repo.prune(&[], Some("0"));
    assert!(target.exists(), "{said}");
}

#[test]
fn a_build_folder_something_has_open_is_kept() {
    let repo = Repo::new();
    let busy = repo.worktree("busy");
    repo.land("busy");
    let artifact = std::fs::File::open(busy.join("target/debug/deps/libwork.rlib")).unwrap();
    let mut holder = Command::new("sleep")
        .arg("60")
        .stdin(artifact)
        .spawn()
        .unwrap();
    let said = repo.prune(&[], Some("0"));
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(busy.join("target").exists(), "{said}");
    assert!(said.contains("in use"), "{said}");
}

#[test]
fn a_build_folder_built_recently_is_kept_until_it_ages() {
    let repo = Repo::new();
    let fresh = repo.worktree("fresh");
    repo.land("fresh");
    let said = repo.prune(&[], None);
    assert!(fresh.join("target").exists(), "{said}");
    assert!(said.contains("built in the last"), "{said}");
    age(&fresh.join("target"));
    let said = repo.prune(&[], None);
    assert!(!fresh.join("target").exists(), "{said}");
}

#[test]
fn a_dry_run_names_what_it_would_delete_and_deletes_nothing() {
    let repo = Repo::new();
    let done = repo.worktree("done");
    repo.land("done");
    let said = repo.prune(&["--dry-run"], Some("0"));
    assert!(done.join("target").exists(), "{said}");
    assert!(
        said.contains("would delete") && said.contains("done/target"),
        "{said}"
    );
}

#[test]
fn a_worktree_something_works_in_keeps_its_build_folder() {
    let repo = Repo::new();
    let busy = repo.worktree("busy");
    repo.land("busy");
    let mut shell = Command::new("sleep")
        .arg("60")
        .current_dir(&busy)
        .spawn()
        .unwrap();
    let said = repo.prune(&[], Some("0"));
    shell.kill().unwrap();
    shell.wait().unwrap();
    assert!(busy.join("target").exists(), "{said}");
    assert!(said.contains("in use"), "{said}");
}

#[test]
fn a_locked_worktree_keeps_its_build_folder() {
    let repo = Repo::new();
    let parked = repo.worktree("parked");
    repo.land("parked");
    repo.git(&["worktree", "lock", parked.to_str().unwrap()]);
    let said = repo.prune(&[], Some("0"));
    assert!(parked.join("target").exists(), "{said}");
    assert!(said.contains("locked"), "{said}");
}
