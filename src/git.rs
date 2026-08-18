//! Minimal git plumbing for the `diff` command: resolve refs, check out base/head,
//! read a file at a ref, and restore the original checkout when done.

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A git working directory. All operations run with `-C dir`.
pub struct Repo {
    dir: PathBuf,
}

impl Repo {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Repo { dir: dir.into() }
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .output()
            .with_context(|| format!("spawning git {}", args.join(" ")))?;
        if !out.status.success() {
            return Err(anyhow!(
                "git {} failed:\n{}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Abbreviated commit hash for a ref.
    pub fn short_sha(&self, r: &str) -> Result<String> {
        self.run(&["rev-parse", "--short", r])
    }

    /// The current checkout as a restorable ref: branch name if on one, else the
    /// detached commit sha.
    pub fn current_ref(&self) -> Result<String> {
        let branch = self.run(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
        match branch {
            Ok(b) if !b.is_empty() => Ok(b),
            _ => self.run(&["rev-parse", "HEAD"]),
        }
    }

    /// True if the working tree has no uncommitted changes.
    pub fn is_clean(&self) -> Result<bool> {
        Ok(self.run(&["status", "--porcelain"])?.is_empty())
    }

    /// Check out `r`. When `force`, overwrite untracked files that would collide
    /// (safe here: `diff` verifies a clean tree on entry, so the only untracked
    /// files mid-run are build artifacts — `Cargo.lock`, `target/` — that we created).
    pub fn checkout(&self, r: &str, force: bool) -> Result<()> {
        if force {
            self.run(&["checkout", "--quiet", "--force", r])?;
        } else {
            self.run(&["checkout", "--quiet", r])?;
        }
        Ok(())
    }

    /// Contents of `path` as it exists at `r`, or `None` if it doesn't exist there.
    pub fn show_file(&self, r: &str, path: &str) -> Option<String> {
        self.run(&["show", &format!("{r}:{path}")]).ok()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}
