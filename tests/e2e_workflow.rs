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

fn ci_workflow() -> String {
    fs::read_to_string(repo(".github/workflows/ci.yml")).expect("ci.yml is tracked")
}

/// The indented body under a top-level YAML key, stopping at the next key.
fn top_level_block<'a>(yml: &'a str, key: &str) -> &'a str {
    let marker = format!("\n{key}:\n");
    let start = yml
        .find(&marker)
        .unwrap_or_else(|| panic!("workflow must declare a top-level `{key}:`"))
        + marker.len();
    let rest = &yml[start..];
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        if line.starts_with(' ') || line.trim().is_empty() {
            end += line.len();
        } else {
            break;
        }
    }
    &rest[..end]
}

/// Text of the YAML block under `  <key>:` inside a top-level block.
fn child_block<'a>(parent: &'a str, key: &str) -> &'a str {
    let marker = format!("  {key}:");
    let start = parent
        .find(&marker)
        .unwrap_or_else(|| panic!("missing `{key}:` trigger"))
        + marker.len();
    let rest = &parent[start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let mut end = line_end;
    for line in rest[line_end..].split_inclusive('\n') {
        if line.trim().is_empty() || line.starts_with("    ") {
            end += line.len();
        } else {
            break;
        }
    }
    &rest[..end]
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

fn assert_cargo_cache_uses_rust_cache(yml: &str, workflow_name: &str, expected_keys: &[&str]) {
    let mut shared_keys = Vec::new();
    for step in yml.split("\n      - ").skip(1) {
        if step.contains("actions/cache") {
            assert!(
                !step.contains("target"),
                "{workflow_name} still caches the raw Cargo `target` directory with \
                 actions/cache: {step}"
            );
        }
        if step.contains("Swatinem/rust-cache@v2") {
            let key = step
                .lines()
                .find_map(|line| line.trim().strip_prefix("shared-key:"))
                .map(str::trim)
                .unwrap_or_else(|| {
                    panic!("{workflow_name}: every rust-cache step needs a shared-key")
                });
            shared_keys.push(key.to_string());
        }
    }
    let mut expected: Vec<String> = expected_keys.iter().map(|k| k.to_string()).collect();
    expected.sort();
    shared_keys.sort();
    assert_eq!(
        shared_keys, expected,
        "{workflow_name} must use Swatinem/rust-cache@v2 with distinct shared-key values"
    );
}

/// Cargo build caches go through `Swatinem/rust-cache`, which keys on the
/// compiler version and active profile; a raw `target` cache goes stale across
/// toolchain and profile changes.
#[test]
fn cargo_caches_use_rust_cache_with_distinct_shared_keys() {
    assert_cargo_cache_uses_rust_cache(&ci_workflow(), "ci.yml", &["lint", "test", "generated"]);
    assert_cargo_cache_uses_rust_cache(&workflow(), "e2e.yml", &["e2e"]);
}

/// Postgres 18+ keeps PGDATA under `/var/lib/postgresql/<major>/docker`, so a
/// tmpfs over `/var/lib/postgresql` puts every ephemeral test database in RAM.
#[test]
fn postgres_service_mounts_its_data_directory_in_tmpfs() {
    for (name, yml) in [("ci.yml", ci_workflow()), ("e2e.yml", workflow())] {
        assert!(
            yml.contains("--tmpfs /var/lib/postgresql"),
            "{name} must mount /var/lib/postgresql as tmpfs on the postgres service"
        );
    }
}

/// Dev/test builds only need `file:line` in backtraces, not full debuginfo;
/// `line-tables-only` shrinks artifacts and link time while keeping
/// `RUST_BACKTRACE=1` useful.
#[test]
fn workflows_keep_line_tables_only_debuginfo() {
    for (name, yml) in [("ci.yml", ci_workflow()), ("e2e.yml", workflow())] {
        assert!(
            yml.contains("CARGO_PROFILE_DEV_DEBUG: \"line-tables-only\"")
                || yml.contains("CARGO_PROFILE_DEV_DEBUG: 'line-tables-only'"),
            "{name} must set CARGO_PROFILE_DEV_DEBUG to line-tables-only"
        );
    }
}

/// A new pull request push should cancel the stale E2E run for the same ref,
/// while a merge to `main` must be allowed to finish.
#[test]
fn e2e_cancels_only_stale_pull_request_runs() {
    let yml = workflow();
    assert!(
        yml.contains("cancel-in-progress: ${{ github.event_name == 'pull_request' }}"),
        "e2e.yml must cancel stale runs on pull requests only"
    );
}

/// `rust-cache` keys on the compiler version reported by the active toolchain,
/// so the pinned toolchain must be installed before the cache step runs.
#[test]
fn e2e_installs_the_pinned_toolchain_before_running_rust_cache() {
    let yml = workflow();
    let toolchain = yml
        .find("rustup show active-toolchain")
        .expect("e2e.yml must install the pinned toolchain from rust-toolchain.toml");
    let cache = yml
        .find("Swatinem/rust-cache@v2")
        .expect("e2e.yml must cache Cargo builds with Swatinem/rust-cache@v2");
    assert!(
        toolchain < cache,
        "e2e.yml must resolve the pinned toolchain before rust-cache computes its key"
    );
}

/// The repository ruleset requires all four CI jobs on every pull request, so
/// `pull_request` must stay unfiltered; a post-merge `push` to `main` only
/// needs to refresh shared caches when a manifest or the workflow changed.
#[test]
fn ci_pull_requests_are_unfiltered_and_main_pushes_are_scoped_to_manifests() {
    let yml = ci_workflow();
    let on = top_level_block(&yml, "on");
    let pr = child_block(on, "pull_request");
    assert!(
        !pr.contains("paths"),
        "ci.yml must keep pull_request unfiltered so every required ruleset check runs"
    );
    let push = child_block(on, "push");
    for path in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "frontend/package-lock.json",
        ".github/workflows/ci.yml",
    ] {
        assert!(
            push.contains(&format!("- {path}")),
            "ci.yml push to main must be scoped to manifest {path}"
        );
    }
}

/// Docs-only pull requests skip the browser probes because `Browser probes` is
/// not a required ruleset check; post-merge runs on `main` only need to refresh
/// the shared cache when a manifest or the workflow changed.
#[test]
fn e2e_pull_requests_ignore_docs_and_main_pushes_are_scoped_to_manifests() {
    let yml = workflow();
    let on = top_level_block(&yml, "on");
    let pr = child_block(on, "pull_request");
    for ignored in ["docs/**", "odd/**", "design/**", "**/*.md"] {
        assert!(
            pr.contains(&format!("- '{ignored}'")) || pr.contains(&format!("- {ignored}")),
            "e2e.yml pull_request paths-ignore must include {ignored}"
        );
    }
    let push = child_block(on, "push");
    for path in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "frontend/package-lock.json",
        ".github/workflows/e2e.yml",
    ] {
        assert!(
            push.contains(&format!("- {path}")),
            "e2e.yml push to main must be scoped to manifest {path}"
        );
    }
}
