//! The analyzer: build one ref and turn it into a [`Breakdown`].
//!
//! This is the only place that shells out to `cargo bloat` / `cargo metadata`.
//! Everything it produces is plain data, so downstream steps stay testable.

use crate::model::{BloatJson, Breakdown};
use anyhow::{anyhow, Context, Result};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Which cargo target to analyze. `cargo bloat` measures exactly one artifact.
#[derive(Debug, Clone)]
pub enum Target {
    Bin(String),
    Example(String),
}

impl Target {
    fn name(&self) -> &str {
        match self {
            Target::Bin(n) | Target::Example(n) => n,
        }
    }
    fn bloat_flags(&self) -> [String; 2] {
        match self {
            Target::Bin(n) => ["--bin".into(), n.clone()],
            Target::Example(n) => ["--example".into(), n.clone()],
        }
    }
    /// Relative artifact path under the release profile dir.
    fn artifact_rel(&self) -> PathBuf {
        match self {
            Target::Bin(n) => PathBuf::from(n),
            Target::Example(n) => Path::new("examples").join(n),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnalyzeOpts {
    /// Path to the Cargo.toml of the project to analyze. `None` = current dir.
    pub manifest_path: Option<PathBuf>,
    pub target: Target,
    /// Extra flags forwarded to the build (features, profile overrides, ...).
    pub cargo_args: Vec<String>,
    /// Label to stamp on the breakdown (usually a short git sha).
    pub reference: String,
}

/// Build `opts.target` in release mode and produce its per-crate [`Breakdown`].
pub fn analyze(opts: &AnalyzeOpts) -> Result<Breakdown> {
    let workspace_members = workspace_members(opts.manifest_path.as_deref())
        .context("reading workspace members from cargo metadata")?;
    let target_dir = target_directory(opts.manifest_path.as_deref())
        .context("reading target directory from cargo metadata")?;

    let bloat = run_cargo_bloat(opts).context("running cargo bloat")?;

    // Gzip the on-disk artifact to estimate transfer cost.
    let artifact = target_dir.join("release").join(opts.target.artifact_rel());
    let gzip_bytes = gzip_size(&artifact)
        .with_context(|| format!("gzipping artifact at {}", artifact.display()))?;

    let crates: BTreeMap<String, u64> =
        bloat.crates.into_iter().map(|c| (c.name, c.size)).collect();

    Ok(Breakdown {
        reference: opts.reference.clone(),
        toolchain: toolchain_version()?,
        binary: opts.target.name().to_string(),
        file_bytes: bloat.file_size,
        text_bytes: bloat.text_section_size,
        gzip_bytes,
        crates,
        workspace_members,
    })
}

fn run_cargo_bloat(opts: &AnalyzeOpts) -> Result<BloatJson> {
    let mut cmd = Command::new("cargo");
    cmd.arg("bloat")
        .arg("--release")
        .arg("--crates")
        .arg("--message-format")
        .arg("json")
        .args(["-n", "0"]);
    if let Some(mp) = &opts.manifest_path {
        cmd.arg("--manifest-path").arg(mp);
    }
    cmd.args(opts.target.bloat_flags());
    cmd.args(&opts.cargo_args);

    let out = cmd.output().context("spawning cargo bloat")?;
    if !out.status.success() {
        return Err(anyhow!(
            "cargo bloat failed ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    // cargo bloat prints the JSON object on the last non-empty stdout line.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .ok_or_else(|| anyhow!("no JSON object in cargo bloat output:\n{stdout}"))?;
    serde_json::from_str(line).with_context(|| format!("parsing cargo bloat JSON: {line}"))
}

/// Names of workspace-local packages, via `cargo metadata --no-deps`.
fn workspace_members(manifest_path: Option<&Path>) -> Result<Vec<String>> {
    let v = cargo_metadata(manifest_path, true)?;
    let members = v["packages"]
        .as_array()
        .map(|pkgs| {
            pkgs.iter()
                .filter_map(|p| p["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok(members)
}

fn target_directory(manifest_path: Option<&Path>) -> Result<PathBuf> {
    let v = cargo_metadata(manifest_path, true)?;
    let dir = v["target_directory"]
        .as_str()
        .ok_or_else(|| anyhow!("cargo metadata had no target_directory"))?;
    Ok(PathBuf::from(dir))
}

fn cargo_metadata(manifest_path: Option<&Path>, no_deps: bool) -> Result<serde_json::Value> {
    let mut cmd = Command::new("cargo");
    cmd.args(["metadata", "--format-version", "1"]);
    if no_deps {
        cmd.arg("--no-deps");
    }
    if let Some(mp) = manifest_path {
        cmd.arg("--manifest-path").arg(mp);
    }
    let out = cmd.output().context("spawning cargo metadata")?;
    if !out.status.success() {
        return Err(anyhow!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    serde_json::from_slice(&out.stdout).context("parsing cargo metadata JSON")
}

fn toolchain_version() -> Result<String> {
    let out = Command::new("rustc")
        .arg("--version")
        .output()
        .context("spawning rustc --version")?;
    let s = String::from_utf8_lossy(&out.stdout);
    // "rustc 1.97.1 (8bab26f4f 2026-07-14)" -> "1.97.1"
    Ok(s.split_whitespace().nth(1).unwrap_or("unknown").to_string())
}

fn gzip_size(path: &Path) -> Result<u64> {
    let bytes =
        std::fs::read(path).with_context(|| format!("reading artifact {}", path.display()))?;
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&bytes)?;
    let compressed = enc.finish()?;
    Ok(compressed.len() as u64)
}
