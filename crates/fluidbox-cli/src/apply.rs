//! Taking a run's result: apply its diff to a local directory.
//!
//! A run never touches the repository it was pointed at — the agent works on a
//! copy inside a sandbox and the change comes back as a patch. That is the
//! safety property, and it is also the first thing that confuses a new user:
//! the run says "completed" and their files are exactly as they left them.
//! `apply` is the explicit second step.
//!
//! It shells out to `git apply` because that is the tool that understands
//! everything a git diff can carry (new files, deletions, modes, renames). The
//! one thing it gets wrong on its own is a target that is a SUBDIRECTORY of a
//! repository: git reads the patch's paths relative to the repository root,
//! filters them by the current directory's prefix, and silently skips all of
//! them — exit 0, nothing applied. Passing that prefix as `--directory` makes
//! the paths line up, so the patch lands where the run's workspace was.

use anyhow::{anyhow, Context, Result};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The directory's path below its repository root (`packages/app/`), empty at
/// the root itself, or `None` when it is not inside a git work tree at all.
fn repo_prefix(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-prefix"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The `git` argument list. `prefix` is `repo_prefix`'s answer.
pub fn git_apply_args(dir: &Path, prefix: Option<&str>, check_only: bool) -> Vec<String> {
    let mut args = vec![
        "-C".to_string(),
        dir.to_string_lossy().to_string(),
        "apply".to_string(),
        // A patch is the agent's output, not ours to lint.
        "--whitespace=nowarn".to_string(),
    ];
    if let Some(p) = prefix
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty())
    {
        args.push(format!("--directory={p}"));
    }
    if check_only {
        args.push("--check".to_string());
    }
    args.push("-".to_string());
    args
}

fn git_apply(dir: &Path, prefix: Option<&str>, check_only: bool, patch: &str) -> Result<()> {
    let mut child = Command::new("git")
        .args(git_apply_args(dir, prefix, check_only))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not run `git` — it must be installed and on PATH")?;
    child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("could not open git's stdin"))?
        .write_all(patch.as_bytes())?;
    let out = child.wait_with_output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(anyhow!("{}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Apply `patch` into `dir`. Always dry-runs first, so a patch that does not
/// fit changes nothing rather than half of the files.
pub fn apply_patch(dir: &Path, patch: &str, check_only: bool) -> Result<()> {
    if !dir.is_dir() {
        return Err(anyhow!("{} is not a directory", dir.display()));
    }
    let prefix = repo_prefix(dir);
    git_apply(dir, prefix.as_deref(), true, patch).map_err(|e| {
        anyhow!(
            "the patch does not apply cleanly to {}:\n{e}\n  \
             The directory has probably changed since the run copied it. Nothing was modified.",
            dir.display()
        )
    })?;
    if check_only {
        return Ok(());
    }
    git_apply(dir, prefix.as_deref(), false, patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const PATCH: &str = "diff --git a/src/cart.js b/src/cart.js\n\
--- a/src/cart.js\n\
+++ b/src/cart.js\n\
@@ -1 +1 @@\n\
-old\n\
+new\n";

    #[test]
    fn at_a_repository_root_no_directory_is_passed() {
        let args = git_apply_args(Path::new("/r"), Some(""), false);
        assert_eq!(args, ["-C", "/r", "apply", "--whitespace=nowarn", "-"]);
        // Outside any repository git already resolves paths against the cwd.
        let args = git_apply_args(Path::new("/r"), None, false);
        assert_eq!(args, ["-C", "/r", "apply", "--whitespace=nowarn", "-"]);
    }

    #[test]
    fn in_a_subdirectory_the_prefix_becomes_the_patch_directory() {
        let args = git_apply_args(Path::new("/r/packages/app"), Some("packages/app/"), true);
        assert_eq!(
            args,
            [
                "-C",
                "/r/packages/app",
                "apply",
                "--whitespace=nowarn",
                "--directory=packages/app",
                "--check",
                "-"
            ]
        );
    }

    /// A scratch directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "fluidbox-cli-apply-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "git {args:?} failed in {}", dir.display());
    }

    fn seed(dir: &Path) {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/cart.js"), "old\n").unwrap();
    }

    #[test]
    fn a_patch_lands_in_a_subdirectory_of_a_repository() {
        // The case plain `git -C <subdir> apply` gets silently wrong.
        let scratch = Scratch::new("subdir");
        git(&scratch.0, &["init", "-q"]);
        let app = scratch.0.join("packages/app");
        seed(&app);
        apply_patch(&app, PATCH, false).expect("applies");
        assert_eq!(
            fs::read_to_string(app.join("src/cart.js")).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn a_patch_lands_at_a_repository_root_and_outside_any_repository() {
        let repo = Scratch::new("root");
        git(&repo.0, &["init", "-q"]);
        seed(&repo.0);
        apply_patch(&repo.0, PATCH, false).expect("applies at the root");
        assert_eq!(
            fs::read_to_string(repo.0.join("src/cart.js")).unwrap(),
            "new\n"
        );

        let plain = Scratch::new("plain");
        seed(&plain.0);
        // Only meaningful when the temp dir is not itself inside a work tree.
        if repo_prefix(&plain.0).is_none() {
            apply_patch(&plain.0, PATCH, false).expect("applies with no repository");
            assert_eq!(
                fs::read_to_string(plain.0.join("src/cart.js")).unwrap(),
                "new\n"
            );
        }
    }

    #[test]
    fn a_patch_that_does_not_fit_changes_nothing_and_says_so() {
        let repo = Scratch::new("stale");
        git(&repo.0, &["init", "-q"]);
        seed(&repo.0);
        fs::write(repo.0.join("src/cart.js"), "someone else's edit\n").unwrap();
        let err = apply_patch(&repo.0, PATCH, false).unwrap_err().to_string();
        assert!(err.contains("does not apply cleanly"), "{err}");
        assert!(err.contains("Nothing was modified"), "{err}");
        assert_eq!(
            fs::read_to_string(repo.0.join("src/cart.js")).unwrap(),
            "someone else's edit\n"
        );
    }

    #[test]
    fn check_only_never_writes() {
        let repo = Scratch::new("check");
        git(&repo.0, &["init", "-q"]);
        seed(&repo.0);
        apply_patch(&repo.0, PATCH, true).expect("would apply");
        assert_eq!(
            fs::read_to_string(repo.0.join("src/cart.js")).unwrap(),
            "old\n"
        );
    }
}
