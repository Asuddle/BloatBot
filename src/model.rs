//! The intermediate data model.
//!
//! One [`Breakdown`] is produced per git ref (base and head). The comparator in
//! [`crate::compare`] takes two of them and is otherwise pure — it never touches
//! git, cargo, or GitHub — so the whole diff can be unit-tested from fixture JSON.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A per-crate size map for a single build of a single binary.
///
/// This is the unit of exchange between the analyzer (which shells out to cargo)
/// and the comparator (which is pure). Serialize it to disk and the diff step can
/// be replayed and tested with no toolchain present.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Breakdown {
    /// Short git ref the binary was built from (e.g. `e4f5g6h`).
    #[serde(rename = "ref")]
    pub reference: String,
    /// Rustc version string the binary was built with, e.g. `1.97.1`.
    /// Recorded so a diff across mismatched toolchains can be flagged.
    pub toolchain: String,
    /// Which binary/example was analyzed (the cargo target name).
    pub binary: String,
    /// On-disk size of the compiled artifact, in bytes. This is the headline number.
    pub file_bytes: u64,
    /// Size of the `.text` section, in bytes. This is what `cargo bloat` attributes
    /// to crates, so per-crate deltas sum toward this, not [`Self::file_bytes`].
    pub text_bytes: u64,
    /// Gzipped size of the artifact, in bytes (a proxy for download/transfer cost).
    pub gzip_bytes: u64,
    /// Per-crate `.text` contribution, keyed by crate name. Sorted for stable output.
    pub crates: BTreeMap<String, u64>,
    /// Names of workspace-local crates ("your code") so the comparator can split
    /// "your code" from third-party dependencies.
    pub workspace_members: Vec<String>,
}

impl Breakdown {
    /// True if `name` is a workspace-local crate (i.e. code in this repo).
    pub fn is_workspace(&self, name: &str) -> bool {
        self.workspace_members.iter().any(|m| m == name)
    }
}

/// The raw JSON emitted by `cargo bloat --crates --message-format json`.
/// Kept separate from [`Breakdown`] because it is an external, unstable contract.
#[derive(Debug, Deserialize)]
pub struct BloatJson {
    #[serde(rename = "file-size")]
    pub file_size: u64,
    #[serde(rename = "text-section-size")]
    pub text_section_size: u64,
    pub crates: Vec<BloatCrate>,
}

#[derive(Debug, Deserialize)]
pub struct BloatCrate {
    pub name: String,
    pub size: u64,
}
