//! Guards for `.github/workflows/e2e.yml`, the on-demand browser-probe suite.
//!
//! That workflow exists to fail when a probe fails (issue #227), and it cannot run
//! outside a GitHub runner. A step that pipes `node "$probe"` through `tee` under
//! the default `bash -e` shell reports the pipeline's last status — `tee`'s zero —
//! so every probe would "pass" and the job would go green with every screen
//! broken. The workflow's own wiring is therefore worth pinning where `cargo test`
//! can see it: these tests read the committed YAML and the binaries it invokes,
//! and say nothing about whether GitHub accepts the file.

use std::fs;
use std::path::{Path, PathBuf};

fn repo(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn workflow() -> String {
    fs::read_to_string(repo(".github/workflows/e2e.yml")).expect("e2e.yml is tracked")
}

/// A failing probe must fail the step that ran it.
#[test]
fn probe_step_propagates_a_failing_probe() {
    let yml = workflow();
    assert!(
        yml.contains("shell: bash"),
        "the probe loop pipes `node \"$probe\"` through `tee`; under the default \
         `bash -e` shell the step sees tee's exit status and reports success for a \
         failing probe. Declare `shell: bash` (which enables pipefail)."
    );
    assert!(
        yml.contains("set -o pipefail"),
        "keep the explicit `set -o pipefail` in the probe step: it is what makes a \
         piped probe's own exit status decide the step, whatever the default shell is."
    );
}

/// The served directory must be the one the SPA build writes.
#[test]
fn frontend_dir_env_matches_the_spa_build_output() {
    let yml = workflow();
    let expected = format!(
        "APP_FRONTEND_DIR: {}",
        organox::config::DEFAULT_FRONTEND_DIR
    );
    assert!(
        yml.contains(&expected),
        "the job env must set `{expected}`: the server falls back to that default and \
         `vite build` writes there, so a different value serves an empty directory."
    );
}

/// The workflow's `create-user` call must match the flags the binary declares.
#[test]
fn create_user_invocation_matches_the_bin() {
    let yml = workflow();
    let bin =
        fs::read_to_string(repo("src/bin/create-user.rs")).expect("create-user.rs is tracked");
    for (flag, field) in [
        ("--email", "email: String"),
        ("--role", "role: Role"),
        ("--password-stdin", "password_stdin: bool"),
        ("--upsert", "upsert: bool"),
    ] {
        assert!(yml.contains(flag), "the workflow stopped passing {flag}");
        assert!(
            bin.contains(field),
            "create-user no longer declares the field behind {flag} ({field})"
        );
    }
    assert!(
        bin.contains("env = \"DATABASE_URL\""),
        "the workflow relies on DATABASE_URL from the environment; the binary must keep \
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
