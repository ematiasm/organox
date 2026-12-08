//! Guards for `.github/workflows/e2e.yml` and `scripts/e2e.sh`, the shared
//! browser E2E harness.
//!
//! A step that pipes a probe through `tee` under plain `bash -e` reports the
//! pipeline's last status — `tee`'s zero — so every probe would "pass" and the
//! job would go green with every screen broken. The workflow and script wiring
//! is therefore worth pinning where `cargo test` can see it: these tests read
//! the committed YAML, the harness script, and the binaries it invokes.

use std::fs;
use std::path::{Path, PathBuf};

fn repo(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn workflow() -> String {
    fs::read_to_string(repo(".github/workflows/e2e.yml")).expect("e2e.yml is tracked")
}

fn harness() -> String {
    fs::read_to_string(repo("scripts/e2e.sh")).expect("scripts/e2e.sh is tracked")
}

/// A failing probe must fail the step that ran it.
#[test]
fn probe_step_propagates_a_failing_probe() {
    let yml = workflow();
    let script = harness();
    assert!(
        yml.contains("shell: bash"),
        "the workflow step must run under `shell: bash`"
    );
    assert!(
        yml.contains("scripts/e2e.sh"),
        "the workflow must invoke the shared `scripts/e2e.sh` harness"
    );
    assert!(
        script.contains("set -euo pipefail") || script.contains("set -o pipefail"),
        "keep `pipefail` enabled in `scripts/e2e.sh`: it is what makes a piped \
         probe's own exit status decide the run instead of `tee`'s zero."
    );
}

/// The served directory must be the one the SPA build writes.
#[test]
fn frontend_dir_env_matches_the_spa_build_output() {
    let script = harness();
    let expected = format!(
        "APP_FRONTEND_DIR=\"{}\"",
        organox::config::DEFAULT_FRONTEND_DIR
    );
    assert!(
        script.contains(&expected),
        "scripts/e2e.sh must set `{expected}`: the server falls back to that default and \
         `vite build` writes there, so a different value serves an empty directory."
    );
}

/// The harness's `create-user` call must match the flags the binary declares.
#[test]
fn create_user_invocation_matches_the_bin() {
    let script = harness();
    let bin =
        fs::read_to_string(repo("src/bin/create-user.rs")).expect("create-user.rs is tracked");
    for (flag, field) in [
        ("--username", "username: String"),
        ("--display-name", "display_name: Option<String>"),
        ("--role", "role: Role"),
        ("--password-stdin", "password_stdin: bool"),
        ("--upsert", "upsert: bool"),
    ] {
        assert!(
            script.contains(flag),
            "scripts/e2e.sh stopped passing {flag}"
        );
        assert!(
            bin.contains(field),
            "create-user no longer declares the field behind {flag} ({field})"
        );
    }
    assert!(
        bin.contains("env = \"DATABASE_URL\""),
        "scripts/e2e.sh relies on DATABASE_URL from the environment; the binary must keep \
         reading it from there"
    );
}

/// The dispatch input must reach bash through the environment, not spliced in.
#[test]
fn probe_input_is_never_spliced_into_the_script() {
    let yml = workflow();
    assert!(
        yml.contains("PROBE_INPUT: ${{ inputs.probe }}"),
        "the dispatch input must arrive as an environment variable"
    );
    assert_eq!(
        yml.matches("inputs.probe").count(),
        1,
        "the dispatch input must appear exactly once, in the step's env, so bash never \
         reads `${{ inputs.probe }}` as a parameter expansion (a fatal bad substitution) \
         and a crafted value cannot be spliced into the script."
    );
}
