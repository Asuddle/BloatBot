//! The pure comparator: two [`Breakdown`]s in, a ranked [`Report`] out.
//!
//! This module has no side effects and no dependency on cargo, git, or GitHub.
//! Everything CI-specific lives elsewhere so this core can be tested from JSON.

use crate::model::Breakdown;
use std::collections::BTreeSet;

/// How a crate's size changed from base to head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Present in head but not base — a newly pulled-in dependency. The interesting case.
    New,
    /// Present in base but not head — a dropped dependency.
    Removed,
    /// Grew beyond the noise floor.
    Grew,
    /// Shrank beyond the noise floor.
    Shrank,
    /// Changed by less than the noise floor (compiler jitter, not real signal).
    Unchanged,
}

/// One row of the attribution table.
#[derive(Debug, Clone)]
pub struct CrateDelta {
    pub name: String,
    pub base: u64,
    pub head: u64,
    /// `head - base`. Positive means growth.
    pub delta: i64,
    /// Whether this is a workspace-local crate ("your code").
    pub is_workspace: bool,
    pub status: Status,
}

impl CrateDelta {
    /// Percent change relative to the base size. `None` for brand-new crates
    /// (base is zero, so a percentage is meaningless — the label is "new").
    pub fn delta_percent(&self) -> Option<f64> {
        if self.base == 0 {
            None
        } else {
            Some((self.delta as f64 / self.base as f64) * 100.0)
        }
    }
}

/// The full comparison result. Purely derived from two [`Breakdown`]s.
#[derive(Debug, Clone)]
pub struct Report {
    pub binary: String,
    pub base_ref: String,
    pub head_ref: String,
    pub base_toolchain: String,
    pub head_toolchain: String,

    pub base_file_bytes: u64,
    pub head_file_bytes: u64,
    /// `.text` section totals. Per-crate attribution sums toward these, not the file
    /// totals, so the difference between them is unattributable data/rodata change.
    pub base_text_bytes: u64,
    pub head_text_bytes: u64,
    pub base_gzip_bytes: u64,
    pub head_gzip_bytes: u64,

    /// Every crate that appears in either side, ranked by absolute delta (largest first).
    /// The top rows *are* the attribution — that's the whole trick; it's just a sort.
    pub rows: Vec<CrateDelta>,
    /// Deltas below the noise floor were collapsed rather than dropped; this is their count
    /// and net byte sum, so the comment can honestly say "+N B across M unchanged crates".
    pub below_floor_count: usize,
    pub below_floor_net: i64,
    /// The noise floor (bytes) used to classify rows as unchanged.
    pub noise_floor: u64,
}

impl Report {
    pub fn file_delta(&self) -> i64 {
        self.head_file_bytes as i64 - self.base_file_bytes as i64
    }
    pub fn file_delta_percent(&self) -> Option<f64> {
        if self.base_file_bytes == 0 {
            None
        } else {
            Some((self.file_delta() as f64 / self.base_file_bytes as f64) * 100.0)
        }
    }
    pub fn toolchain_mismatch(&self) -> bool {
        self.base_toolchain != self.head_toolchain
    }
    /// Change in the `.text` section — the portion the per-crate table accounts for.
    pub fn text_delta(&self) -> i64 {
        self.head_text_bytes as i64 - self.base_text_bytes as i64
    }
    /// The part of the file-size change that per-crate `.text` attribution does *not*
    /// explain: data/rodata sections, symbol tables, alignment padding, etc. Reported
    /// honestly rather than silently folded into the crate rows.
    pub fn unattributed_delta(&self) -> i64 {
        self.file_delta() - self.text_delta()
    }
    /// Rows that are genuinely interesting (above the floor), for the compact table.
    pub fn significant_rows(&self) -> impl Iterator<Item = &CrateDelta> {
        self.rows.iter().filter(|r| r.status != Status::Unchanged)
    }
    /// The newly introduced dependencies, largest first — the callout material.
    pub fn new_dependencies(&self) -> impl Iterator<Item = &CrateDelta> {
        self.rows
            .iter()
            .filter(|r| r.status == Status::New && !r.is_workspace)
    }
}

/// Compare two breakdowns into a ranked report. Pure.
///
/// `noise_floor` is the byte threshold below which a change is treated as compiler
/// jitter and folded into the "unchanged" bucket, so we don't cry wolf over 12 bytes.
/// New and removed crates are always reported regardless of the floor.
pub fn compare(base: &Breakdown, head: &Breakdown, noise_floor: u64) -> Report {
    let names: BTreeSet<&String> = base.crates.keys().chain(head.crates.keys()).collect();

    let mut rows: Vec<CrateDelta> = Vec::with_capacity(names.len());
    let mut below_floor_count = 0usize;
    let mut below_floor_net = 0i64;

    for name in names {
        let b = base.crates.get(name).copied().unwrap_or(0);
        let h = head.crates.get(name).copied().unwrap_or(0);
        let delta = h as i64 - b as i64;
        // A crate is "yours" if either side's build considered it a workspace member.
        let is_workspace = head.is_workspace(name) || base.is_workspace(name);

        let status = if b == 0 && h > 0 {
            Status::New
        } else if h == 0 && b > 0 {
            Status::Removed
        } else if delta.unsigned_abs() < noise_floor {
            below_floor_count += 1;
            below_floor_net += delta;
            Status::Unchanged
        } else if delta > 0 {
            Status::Grew
        } else {
            Status::Shrank
        };

        rows.push(CrateDelta {
            name: name.clone(),
            base: b,
            head: h,
            delta,
            is_workspace,
            status,
        });
    }

    // Rank by absolute delta, largest first. Ties broken by name for stable output.
    rows.sort_by(|a, b| {
        b.delta
            .unsigned_abs()
            .cmp(&a.delta.unsigned_abs())
            .then_with(|| a.name.cmp(&b.name))
    });

    Report {
        binary: head.binary.clone(),
        base_ref: base.reference.clone(),
        head_ref: head.reference.clone(),
        base_toolchain: base.toolchain.clone(),
        head_toolchain: head.toolchain.clone(),
        base_file_bytes: base.file_bytes,
        head_file_bytes: head.file_bytes,
        base_text_bytes: base.text_bytes,
        head_text_bytes: head.text_bytes,
        base_gzip_bytes: base.gzip_bytes,
        head_gzip_bytes: head.gzip_bytes,
        rows,
        below_floor_count,
        below_floor_net,
        noise_floor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Breakdown;

    fn bd(reference: &str, file: u64, crates: &[(&str, u64)], ws: &[&str]) -> Breakdown {
        Breakdown {
            reference: reference.into(),
            toolchain: "1.97.1".into(),
            binary: "myapp".into(),
            file_bytes: file,
            text_bytes: crates.iter().map(|(_, s)| s).sum(),
            gzip_bytes: file / 3,
            crates: crates.iter().map(|(n, s)| (n.to_string(), *s)).collect(),
            workspace_members: ws.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn new_dependency_is_detected_and_ranked_first() {
        let base = bd(
            "aaa",
            1_000_000,
            &[("tokio", 402_000), ("myapp", 54_000)],
            &["myapp"],
        );
        let head = bd(
            "bbb",
            1_047_000,
            &[
                ("tokio", 402_000),
                ("myapp", 60_000),
                ("serde_json", 41_000),
            ],
            &["myapp"],
        );
        let report = compare(&base, &head, 512);

        // Largest absolute delta ranks first: serde_json (+41k) over myapp (+6k).
        assert_eq!(report.rows[0].name, "serde_json");
        assert_eq!(report.rows[0].status, Status::New);
        assert_eq!(report.rows[0].delta, 41_000);
        assert!(
            report.rows[0].delta_percent().is_none(),
            "new crate has no %"
        );

        // myapp is flagged as workspace-local ("your code").
        let myapp = report.rows.iter().find(|r| r.name == "myapp").unwrap();
        assert!(myapp.is_workspace);
        assert_eq!(myapp.status, Status::Grew);
        assert_eq!(myapp.delta, 6_000);

        // The new-dependency callout picks up serde_json only.
        let new: Vec<_> = report.new_dependencies().map(|r| r.name.as_str()).collect();
        assert_eq!(new, vec!["serde_json"]);
    }

    #[test]
    fn noise_floor_collapses_small_deltas() {
        let base = bd("aaa", 500_000, &[("a", 10_000), ("b", 20_000)], &[]);
        let head = bd("bbb", 500_200, &[("a", 10_100), ("b", 20_100)], &[]);
        let report = compare(&base, &head, 512);

        // Both +100 deltas are below the 512 B floor → unchanged, collapsed.
        assert_eq!(report.below_floor_count, 2);
        assert_eq!(report.below_floor_net, 200);
        assert_eq!(report.significant_rows().count(), 0);
    }

    #[test]
    fn removed_dependency_is_detected() {
        let base = bd(
            "aaa",
            500_000,
            &[("openssl", 80_000), ("app", 10_000)],
            &["app"],
        );
        let head = bd(
            "bbb",
            420_000,
            &[("rustls", 60_000), ("app", 10_000)],
            &["app"],
        );
        let report = compare(&base, &head, 512);

        let openssl = report.rows.iter().find(|r| r.name == "openssl").unwrap();
        assert_eq!(openssl.status, Status::Removed);
        assert_eq!(openssl.delta, -80_000);
        let rustls = report.rows.iter().find(|r| r.name == "rustls").unwrap();
        assert_eq!(rustls.status, Status::New);
    }

    #[test]
    fn toolchain_mismatch_is_flagged() {
        let base = bd("aaa", 100, &[("a", 100)], &[]);
        let mut head = bd("bbb", 100, &[("a", 100)], &[]);
        head.toolchain = "1.80.0".into();
        let report = compare(&base, &head, 1);
        assert!(report.toolchain_mismatch());
    }
}
