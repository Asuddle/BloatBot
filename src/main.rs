//! bloatbot — attribute compiled-binary size changes to specific crates and to
//! your own code.
//!
//! Milestone 1 lives entirely in the terminal: `bloatbot diff <base> <head>
//! --bin <name>` builds both refs, diffs them per-crate, and prints a ranked
//! attribution table. `analyze` and `compare` expose the two halves separately so
//! the pure core can be exercised from fixture JSON with no toolchain in the loop.

mod analyze;
mod attribute;
mod compare;
mod git;
mod model;
mod render;

use analyze::{analyze, AnalyzeOpts, Target};
use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use model::Breakdown;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "bloatbot", version, about = "Why did my binary change size?")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build one ref and emit its per-crate breakdown as JSON.
    Analyze(AnalyzeArgs),
    /// Diff two breakdown JSON files and render the report (pure — no build).
    Compare(CompareArgs),
    /// The whole flow: build two git refs, diff them, print the attribution.
    Diff(DiffArgs),
}

/// Which cargo target to measure. Exactly one of `--bin`/`--example` is required.
#[derive(Args, Clone)]
struct TargetArgs {
    /// Binary target name to analyze (required in workspaces with several).
    #[arg(long)]
    bin: Option<String>,
    /// Example target name to analyze instead of a binary.
    #[arg(long)]
    example: Option<String>,
}

impl TargetArgs {
    fn resolve(&self) -> Result<Target> {
        match (&self.bin, &self.example) {
            (Some(b), None) => Ok(Target::Bin(b.clone())),
            (None, Some(e)) => Ok(Target::Example(e.clone())),
            (None, None) => bail!("specify a target with --bin <NAME> or --example <NAME>"),
            (Some(_), Some(_)) => bail!("--bin and --example are mutually exclusive"),
        }
    }
}

#[derive(Args)]
struct AnalyzeArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Path to the Cargo.toml of the project to analyze.
    #[arg(long)]
    manifest_path: Option<PathBuf>,
    /// Label to stamp on the breakdown (defaults to "local").
    #[arg(long, default_value = "local")]
    r#ref: String,
    /// Extra args forwarded to the build, e.g. --cargo-args="--features foo".
    #[arg(long, allow_hyphen_values = true)]
    cargo_args: Option<String>,
    /// Write JSON here instead of stdout.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

#[derive(Args)]
struct CompareArgs {
    /// Base breakdown JSON (from `analyze`).
    base: PathBuf,
    /// Head breakdown JSON (from `analyze`).
    head: PathBuf,
    #[command(flatten)]
    common: CompareCommon,
}

#[derive(Args)]
struct CompareCommon {
    /// Ignore per-crate changes smaller than this many bytes (compiler jitter).
    #[arg(long, default_value_t = 512)]
    noise_floor: u64,
    /// Emit the raw report as JSON instead of a Markdown comment.
    #[arg(long)]
    json: bool,
    /// Fail (exit 2) if the binary grows by more than this percent. Off by default.
    #[arg(long)]
    fail_threshold_percent: Option<f64>,
}

#[derive(Args)]
struct DiffArgs {
    /// Base git ref (e.g. the PR's base branch or a commit sha).
    base: String,
    /// Head git ref (e.g. HEAD).
    #[arg(default_value = "HEAD")]
    head: String,
    #[command(flatten)]
    target: TargetArgs,
    /// Path to the Cargo.toml of the project to analyze.
    #[arg(long)]
    manifest_path: Option<PathBuf>,
    /// Extra args forwarded to both builds, e.g. --cargo-args="--features foo".
    #[arg(long, allow_hyphen_values = true)]
    cargo_args: Option<String>,
    /// Skip Cargo.lock diff + cargo tree cause attribution.
    #[arg(long)]
    no_attribution: bool,
    #[command(flatten)]
    common: CompareCommon,
}

fn split_cargo_args(s: &Option<String>) -> Vec<String> {
    s.as_deref()
        .map(|s| s.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("bloatbot: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Command::Analyze(a) => cmd_analyze(a),
        Command::Compare(c) => cmd_compare(c),
        Command::Diff(d) => cmd_diff(d),
    }
}

fn cmd_analyze(a: AnalyzeArgs) -> Result<ExitCode> {
    let opts = AnalyzeOpts {
        manifest_path: a.manifest_path,
        target: a.target.resolve()?,
        cargo_args: split_cargo_args(&a.cargo_args),
        reference: a.r#ref,
    };
    let breakdown = analyze(&opts)?;
    let json = serde_json::to_string_pretty(&breakdown)?;
    match a.output {
        Some(p) => std::fs::write(&p, json).with_context(|| format!("writing {}", p.display()))?,
        None => println!("{json}"),
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_compare(c: CompareArgs) -> Result<ExitCode> {
    let base = read_breakdown(&c.base)?;
    let head = read_breakdown(&c.head)?;
    emit(&base, &head, &c.common, None, None, None)
}

fn read_breakdown(p: &Path) -> Result<Breakdown> {
    let s = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
    serde_json::from_str(&s).with_context(|| format!("parsing breakdown {}", p.display()))
}

fn cmd_diff(d: DiffArgs) -> Result<ExitCode> {
    // Locate the repo: the manifest's directory, or the current directory.
    let repo_dir = d
        .manifest_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = git::Repo::at(&repo_dir);

    if !repo.is_clean()? {
        bail!(
            "working tree at {} has uncommitted changes; commit or stash before running diff \
             (it checks out other refs and would lose them)",
            repo.dir().display()
        );
    }

    let target = d.target.resolve()?;
    let base_sha = repo.short_sha(&d.base).context("resolving base ref")?;
    let head_sha = repo.short_sha(&d.head).context("resolving head ref")?;
    let original = repo.current_ref()?;
    let cargo_args = split_cargo_args(&d.cargo_args);

    // Grab lockfiles at each ref up front (independent of checkout order).
    let base_lock = repo.show_file(&d.base, "Cargo.lock");
    let head_lock = repo.show_file(&d.head, "Cargo.lock");

    // Restore the original checkout no matter how we exit.
    let _guard = CheckoutGuard {
        repo: &repo,
        original: original.clone(),
    };

    eprintln!("bloatbot: building base {base_sha} …");
    repo.checkout(&d.base, true)?;
    let base_bd = analyze(&AnalyzeOpts {
        manifest_path: d.manifest_path.clone(),
        target: target.clone(),
        cargo_args: cargo_args.clone(),
        reference: base_sha.clone(),
    })
    .context("analyzing base ref")?;

    eprintln!("bloatbot: building head {head_sha} …");
    repo.checkout(&d.head, true)?;
    let head_bd = analyze(&AnalyzeOpts {
        manifest_path: d.manifest_path.clone(),
        target: target.clone(),
        cargo_args: cargo_args.clone(),
        reference: head_sha.clone(),
    })
    .context("analyzing head ref")?;

    let (base_lock, head_lock) = if d.no_attribution {
        (None, None)
    } else {
        (base_lock.as_deref(), head_lock.as_deref())
    };
    emit(
        &base_bd,
        &head_bd,
        &d.common,
        (!d.no_attribution)
            .then_some(d.manifest_path.as_deref())
            .flatten(),
        base_lock,
        head_lock,
    )
    // _guard drops here → original checkout restored.
}

/// Shared tail: compare, (optionally) attribute, render, and apply the gate.
fn emit(
    base: &Breakdown,
    head: &Breakdown,
    common: &CompareCommon,
    attribution_manifest: Option<&Path>,
    base_lock: Option<&str>,
    head_lock: Option<&str>,
) -> Result<ExitCode> {
    let report = compare::compare(base, head, common.noise_floor);

    if common.json {
        // A stable, machine-readable view of the diff for scripting/tests.
        println!("{}", report_to_json(&report)?);
    } else {
        let attributions: BTreeMap<String, attribute::Attribution> =
            if base_lock.is_some() || head_lock.is_some() || attribution_manifest.is_some() {
                attribute::attribute(&report, attribution_manifest, base_lock, head_lock)
            } else {
                BTreeMap::new()
            };
        println!("{}", render::render(&report, &attributions));
    }

    // Optional threshold gate (Milestone 4). Off unless a threshold is set.
    if let Some(limit) = common.fail_threshold_percent {
        if let Some(pct) = report.file_delta_percent() {
            if pct > limit {
                eprintln!(
                    "bloatbot: binary grew {pct:+.1}%, exceeding threshold of {limit:.1}% — failing."
                );
                return Ok(ExitCode::from(2));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn report_to_json(report: &compare::Report) -> Result<String> {
    use serde_json::json;
    let rows: Vec<_> = report
        .rows
        .iter()
        .map(|r| {
            json!({
                "crate": r.name,
                "base": r.base,
                "head": r.head,
                "delta": r.delta,
                "workspace": r.is_workspace,
                "status": format!("{:?}", r.status),
            })
        })
        .collect();
    let v = json!({
        "binary": report.binary,
        "base_ref": report.base_ref,
        "head_ref": report.head_ref,
        "base_file_bytes": report.base_file_bytes,
        "head_file_bytes": report.head_file_bytes,
        "file_delta": report.file_delta(),
        "file_delta_percent": report.file_delta_percent(),
        "toolchain_mismatch": report.toolchain_mismatch(),
        "rows": rows,
    });
    Ok(serde_json::to_string_pretty(&v)?)
}

/// Restores the original checkout on drop, so a mid-run failure never leaves the
/// user's repo parked on the base ref.
struct CheckoutGuard<'a> {
    repo: &'a git::Repo,
    original: String,
}

impl Drop for CheckoutGuard<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.repo.checkout(&self.original, true) {
            eprintln!(
                "bloatbot: WARNING: failed to restore checkout to {}: {e:#}",
                self.original
            );
        }
    }
}
