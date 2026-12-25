//! Lightweight git branch switching for the status strip.
//!
//! The user-facing switch operation shells out to `git`: local heads are
//! listed with `for-each-ref`, the working tree is checked with `status`,
//! and `switch` changes branches. Hooks are disabled, optional locks are
//! skipped, and the inherited `GIT_DIR`/`GIT_WORK_TREE` environment is
//! dropped, so the repository under `cwd` is the one used. No remotes, no
//! force, no shell.

use std::path::Path;
use std::process::Command;

/// One git invocation: `-C cwd`, clean environment, no shell. Returns the
/// stdout, or a generic failure error without stderr.
fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err("git command failed".to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// True when `name` is a plausible local branch name. This is a pre-check
/// only; the real guard is the fresh list in `select`.
fn valid_branch_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    if name.starts_with('-')
        || name.starts_with('.')
        || name.ends_with('.')
        || name.ends_with(".lock")
    {
        return false;
    }
    if name.contains("..")
        || name.contains("@{")
        || name.contains("//")
        || name.starts_with('/')
        || name.ends_with('/')
    {
        return false;
    }
    for ch in name.chars() {
        if ch.is_whitespace()
            || ch == '~'
            || ch == '^'
            || ch == ':'
            || ch == '?'
            || ch == '*'
            || ch == '['
            || ch == '\\'
        {
            return false;
        }
    }
    true
}

/// Local heads of the repository at `cwd`.
pub(crate) fn branches(cwd: &Path) -> Result<Vec<String>, String> {
    let output = run_git(
        cwd,
        &["for-each-ref", "refs/heads", "--format=%(refname:strip=2)"],
    )?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Switch the repository at `cwd` to local branch `name`.
///
/// The working tree must be clean, including untracked files. The name is
/// validated and re-checked against a fresh local-head list immediately
/// before the switch, so a stale name cannot be acted on.
pub(crate) fn select(cwd: &Path, name: &str) -> Result<(), String> {
    if !valid_branch_name(name) {
        return Err(format!("invalid branch name: {name}"));
    }
    let porcelain = run_git(cwd, &["status", "--porcelain", "--untracked-files=all"])?;
    if !porcelain.trim().is_empty() {
        return Err("working tree is dirty; refusing to switch".to_owned());
    }
    let heads = branches(cwd)?;
    if !heads.iter().any(|head| head == name) {
        return Err(format!("unknown local branch: {name}"));
    }
    run_git(cwd, &["switch", "--no-guess", name])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("local-git-{label}-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn accepts_plain_and_slashed_names() {
        assert!(valid_branch_name("main"));
        assert!(valid_branch_name("feature/login"));
        assert!(valid_branch_name("release-2026.12"));
    }

    #[test]
    fn rejects_option_and_ref_injection() {
        for bad in [
            "", "-x", "-C", ".", ".hidden", "foo.lock", "a..b", "a b", "a\tb", "a~b", "a^b", "a:b",
            "a?b", "a*b", "a[b", "a\\b", "a@{b", "/x", "x/", "a//b", "foo.",
        ] {
            assert!(!valid_branch_name(bad), "accepted {bad:?}");
        }
    }

    #[test]
    fn lists_heads_in_a_fresh_repo() {
        let dir = temp_dir("list");

        let outcome = (|| -> Result<Vec<String>, String> {
            run_git(&dir, &["init", "-q"])?;
            run_git(
                &dir,
                &[
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "user.name=Test",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "--allow-empty",
                    "-q",
                    "-m",
                    "test",
                ],
            )?;
            branches(&dir)
        })();
        let _ = std::fs::remove_dir_all(&dir);
        let heads = outcome.expect("branches");
        assert_eq!(heads.len(), 1, "expected one head, got {heads:?}");
    }

    #[test]
    fn branches_errors_outside_a_repo() {
        let dir = temp_dir("not-a-repo");
        let outcome = branches(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(outcome.is_err());
    }
}
