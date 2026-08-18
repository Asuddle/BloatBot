//! Cause attribution — the differentiator.
//!
//! Knowing a crate grew is table stakes. The value is answering *why*: which of
//! my changes dragged this in. Two cheap signals:
//!  1. Diff `Cargo.lock` — a name present in head but not base was newly locked.
//!  2. `cargo tree --invert <crate>` — the dependency chain from a workspace crate
//!     down to the offender, so we can say `myapp → config-loader → serde_json`.

use crate::compare::Report;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

/// Why a crate is in the build, for the "new dependency" callout.
#[derive(Debug, Clone, Default)]
pub struct Attribution {
    /// True if the crate appears in head's `Cargo.lock` but not base's.
    pub newly_in_lock: bool,
    /// A representative dependency chain, workspace-crate first, offender last:
    /// `["myapp", "config-loader", "serde_json"]`. `None` if it couldn't be resolved.
    pub chain: Option<Vec<String>>,
}

/// Package names recorded in a `Cargo.lock` (parsed without a TOML dependency —
/// the file is simple and stable enough for a line scan).
pub fn parse_lock_package_names(lock: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_package = false;
    for line in lock.lines() {
        let t = line.trim();
        if t == "[[package]]" {
            in_package = true;
        } else if t.starts_with('[') {
            in_package = false;
        } else if in_package {
            if let Some(rest) = t.strip_prefix("name") {
                if let Some(v) = rest.trim_start().strip_prefix('=') {
                    let name = v.trim().trim_matches('"');
                    if !name.is_empty() {
                        names.insert(name.to_string());
                    }
                }
            }
        }
    }
    names
}

/// Crate names present in head's lockfile but not base's.
pub fn lock_added_crates(base_lock: &str, head_lock: &str) -> BTreeSet<String> {
    let base = parse_lock_package_names(base_lock);
    let head = parse_lock_package_names(head_lock);
    head.difference(&base).cloned().collect()
}

/// Resolve a representative dependency chain for `crate_name` via `cargo tree --invert`.
///
/// Returns the path workspace-crate → ... → `crate_name`, or `None` if cargo tree
/// can't place it (e.g. it's a build/dev-only edge under the current settings).
pub fn invert_chain(manifest_path: Option<&Path>, crate_name: &str) -> Result<Option<Vec<String>>> {
    let mut cmd = Command::new("cargo");
    cmd.args(["tree", "--invert", crate_name, "--prefix", "depth"]);
    if let Some(mp) = manifest_path {
        cmd.arg("--manifest-path").arg(mp);
    }
    let out = cmd.output().context("spawning cargo tree --invert")?;
    if !out.status.success() {
        // Not fatal — attribution is best-effort. The crate may simply not be a
        // normal-dependency edge; the diff itself is still valid.
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(parse_invert_chain(&stdout))
}

/// Parse `cargo tree --invert --prefix depth` output into one representative chain.
///
/// Each line is `<depth><name> v<version> ...`. Depth 0 is the queried crate;
/// increasing depth walks toward the dependents that pull it in. We follow the
/// first strictly-increasing run (the first branch, depth-first) and reverse it so
/// it reads from the workspace crate down to the offender.
pub fn parse_invert_chain(tree: &str) -> Option<Vec<String>> {
    let mut chain: Vec<String> = Vec::new();
    let mut expected_depth = 0usize;
    for line in tree.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let digits: String = line.chars().take_while(|c| c.is_ascii_digit()).collect();
        let depth: usize = match digits.parse() {
            Ok(d) => d,
            Err(_) => continue,
        };
        let rest = &line[digits.len()..];
        let name = rest.split_whitespace().next().unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        if depth == expected_depth {
            chain.push(name);
            expected_depth += 1;
        } else if depth < expected_depth {
            // We've left the first branch; the chain we have is complete.
            break;
        }
        // depth > expected_depth shouldn't happen for a well-formed tree; ignore.
    }
    if chain.is_empty() {
        None
    } else {
        chain.reverse(); // depth 0 (offender) was first; make it last.
        Some(chain)
    }
}

/// Build attribution for every newly-introduced dependency in `report`.
pub fn attribute(
    report: &Report,
    manifest_path: Option<&Path>,
    base_lock: Option<&str>,
    head_lock: Option<&str>,
) -> BTreeMap<String, Attribution> {
    let added = match (base_lock, head_lock) {
        (Some(b), Some(h)) => lock_added_crates(b, h),
        _ => BTreeSet::new(),
    };

    let mut map = BTreeMap::new();
    for row in report.new_dependencies() {
        let chain = invert_chain(manifest_path, &row.name).ok().flatten();
        map.insert(
            row.name.clone(),
            Attribution {
                newly_in_lock: added.contains(&row.name),
                chain,
            },
        );
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_LOCK: &str = r#"
version = 3

[[package]]
name = "myapp"
version = "0.1.0"

[[package]]
name = "tokio"
version = "1.40.0"
"#;

    const HEAD_LOCK: &str = r#"
version = 3

[[package]]
name = "myapp"
version = "0.1.0"

[[package]]
name = "tokio"
version = "1.40.0"

[[package]]
name = "serde_json"
version = "1.0.100"
"#;

    #[test]
    fn parses_package_names() {
        let names = parse_lock_package_names(BASE_LOCK);
        assert!(names.contains("myapp"));
        assert!(names.contains("tokio"));
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn detects_added_lock_entry() {
        let added = lock_added_crates(BASE_LOCK, HEAD_LOCK);
        assert_eq!(added.into_iter().collect::<Vec<_>>(), vec!["serde_json"]);
    }

    #[test]
    fn parses_invert_chain_and_orders_workspace_first() {
        let tree = "0serde_json v1.0.100\n1config-loader v0.1.0\n2myapp v0.1.0\n";
        let chain = parse_invert_chain(tree).unwrap();
        assert_eq!(chain, vec!["myapp", "config-loader", "serde_json"]);
    }

    #[test]
    fn invert_chain_stops_at_first_branch() {
        // A second branch (depth drops back) must not extend the first chain.
        let tree = "0dep v1\n1a v1\n2root v1\n1b v1\n2root v1\n";
        let chain = parse_invert_chain(tree).unwrap();
        assert_eq!(chain, vec!["root", "a", "dep"]);
    }
}
