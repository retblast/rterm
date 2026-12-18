//! Lightweight git branch detection for the status strip.
//!
//! The check is filesystem-only: no `git` process is spawned. The result
//! is cached, so painting the footer costs nothing on most frames.
//!
//! This is a display hint only. It reads `HEAD` of the nearest enclosing
//! work tree. It does not run `git status`, so it says nothing about
//! dirty files, ahead or behind counts.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The branch of the repository that contains a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    /// The branch name, or a short hash when HEAD is detached.
    pub name: String,
    /// True when the repository is not on a branch.
    pub detached: bool,
}

/// How long a cached answer stays valid.
const CACHE: Duration = Duration::from_secs(2);

/// Walk up from `dir` looking for a git work tree.
pub(crate) fn detect(dir: &Path) -> Option<Branch> {
    let mut current = Some(dir);
    while let Some(dir) = current {
        let git = dir.join(".git");
        if git.is_dir() {
            return read_head(git.join("HEAD"));
        }
        if git.is_file() {
            // A linked work tree or a submodule: `.git` holds a pointer
            // to the real git directory.
            let text = fs::read_to_string(&git).ok()?;
            let target = text.trim().strip_prefix("gitdir:")?.trim();
            let target = PathBuf::from(target);
            let gitdir = if target.is_absolute() {
                target
            } else {
                dir.join(target)
            };
            return read_head(gitdir.join("HEAD"));
        }
        current = dir.parent();
    }
    None
}

fn read_head(path: PathBuf) -> Option<Branch> {
    let head = fs::read_to_string(path).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref: refs/heads/") {
        let name = reference.trim();
        if name.is_empty() {
            return None;
        }
        return Some(Branch {
            name: name.to_owned(),
            detached: false,
        });
    }
    let hash = head.split_whitespace().next()?;
    if hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(Branch {
            name: hash[..7].to_owned(),
            detached: true,
        });
    }
    None
}

/// Cached branch lookup used by the status strip.
pub(crate) struct Watcher {
    inner: RefCell<Cache>,
}

struct Cache {
    directory: Option<PathBuf>,
    branch: Option<Branch>,
    checked: Option<Instant>,
}

impl Watcher {
    pub(crate) fn new() -> Self {
        Self {
            inner: RefCell::new(Cache {
                directory: None,
                branch: None,
                checked: None,
            }),
        }
    }

    /// The branch of the repository that contains `cwd`, if any.
    ///
    /// The filesystem is consulted at most once per [`CACHE`] per
    /// directory. Between checks the previous answer is returned.
    pub(crate) fn branch(&self, cwd: &Path) -> Option<Branch> {
        let mut cache = match self.inner.try_borrow_mut() {
            Ok(cache) => cache,
            // Another reader holds the cache. Report the last answer.
            Err(_) => return self.inner.try_borrow().ok()?.branch.clone(),
        };
        let stale = cache.directory.as_deref() != Some(cwd)
            || cache.checked.is_none_or(|t| t.elapsed() >= CACHE);
        if stale {
            cache.branch = detect(cwd);
            cache.directory = Some(cwd.to_path_buf());
            cache.checked = Some(Instant::now());
        }
        cache.branch.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rterm-git-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_branch_from_a_git_directory() {
        let root = temp_dir("plain");
        let nested = root.join("a/b/c");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/feature/xy\n").unwrap();
        fs::create_dir_all(&nested).unwrap();
        let branch = detect(&nested).unwrap();
        assert_eq!(branch.name, "feature/xy");
        assert!(!branch.detached);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_a_detached_head_as_a_short_hash() {
        let root = temp_dir("detached");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(
            root.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        let branch = detect(&root).unwrap();
        assert_eq!(branch.name, "0123456");
        assert!(branch.detached);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn follows_a_git_file_pointer() {
        let root = temp_dir("linked");
        let actual = root.join("real");
        fs::create_dir_all(&actual).unwrap();
        fs::write(actual.join("HEAD"), "ref: refs/heads/linked\n").unwrap();
        let worktree = root.join("wt");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", actual.display()),
        )
        .unwrap();
        let branch = detect(&worktree).unwrap();
        assert_eq!(branch.name, "linked");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn returns_none_outside_a_repository() {
        let root = temp_dir("plain-dir");
        assert_eq!(detect(&root), None);
        let _ = fs::remove_dir_all(&root);
    }
}
