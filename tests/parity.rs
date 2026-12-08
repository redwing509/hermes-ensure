//! Runs tests/golden/gen.py --check against this build (see the README). Needs python3 and flock(1).
use std::process::Command;

#[test]
fn scenarios_match_original_bash() {
    let bin = env!("CARGO_BIN_EXE_hermes-ensure");
    let gen = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/gen.py");
    let out = Command::new("python3")
        .args([gen, "--check", bin])
        .output()
        .expect("python3");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
