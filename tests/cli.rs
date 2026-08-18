//! End-to-end tests of the `compare` subcommand against fixture JSON.
//!
//! These exercise the whole pure pipeline — parse → compare → render — through the
//! real binary, with no toolchain, git, or network in the loop. `compare` is the
//! seam that makes that possible.

use std::path::PathBuf;
use std::process::Command;

fn bloatbot() -> Command {
    Command::new(env!("CARGO_BIN_EXE_bloatbot"))
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn compare_renders_markdown_report() {
    let out = bloatbot()
        .arg("compare")
        .arg(fixture("base.json"))
        .arg(fixture("head.json"))
        .output()
        .expect("run bloatbot compare");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let md = String::from_utf8(out.stdout).unwrap();
    assert!(md.contains("<!-- bloatbot -->"), "must carry sticky marker");
    assert!(md.contains("grew"), "headline reports growth");
    // serde_json is new and the largest mover — it must lead the callout.
    assert!(md.contains("🆕 serde_json"), "new dependency flagged");
    assert!(
        md.contains("New dependencies introduced by this PR"),
        "why callout present"
    );
    assert!(
        md.contains("myapp (you)"),
        "workspace crate labeled as yours"
    );
}

#[test]
fn compare_json_is_machine_readable() {
    let out = bloatbot()
        .args(["compare"])
        .arg(fixture("base.json"))
        .arg(fixture("head.json"))
        .arg("--json")
        .output()
        .expect("run bloatbot compare --json");
    assert!(out.status.success());

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["binary"], "myapp");
    // The largest-delta row ranks first: serde_json (+41984).
    assert_eq!(v["rows"][0]["crate"], "serde_json");
    assert_eq!(v["rows"][0]["status"], "New");
    assert_eq!(v["file_delta"], 1601536i64 - 1552384i64);
}

#[test]
fn threshold_gate_fails_when_exceeded() {
    // Head is ~3.2% larger than base; a 1% threshold must trip the gate (exit 2).
    let status = bloatbot()
        .arg("compare")
        .arg(fixture("base.json"))
        .arg(fixture("head.json"))
        .args(["--fail-threshold-percent", "1"])
        .status()
        .expect("run bloatbot compare with gate");
    assert_eq!(status.code(), Some(2), "gate should exit 2 when exceeded");
}

#[test]
fn threshold_gate_passes_when_under_limit() {
    let status = bloatbot()
        .arg("compare")
        .arg(fixture("base.json"))
        .arg(fixture("head.json"))
        .args(["--fail-threshold-percent", "50"])
        .status()
        .expect("run bloatbot compare with generous gate");
    assert_eq!(status.code(), Some(0), "gate should pass when under limit");
}
