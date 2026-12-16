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

/// The YAML block for a job under `jobs:`, stopping at the next job key.
fn job_block<'a>(yml: &'a str, job: &str) -> &'a str {
    let marker = format!("\n  {job}:\n");
    let start = yml
        .find(&marker)
        .unwrap_or_else(|| panic!("ci.yml must declare a `{job}` job"))
        + marker.len();
    let rest = &yml[start..];
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        if line.starts_with("    ") || line.trim().is_empty() {
            end += line.len();
        } else {
            break;
        }
    }
    &rest[..end]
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

/// With `autotests = false`, Cargo only builds the explicit `[[test]]`
/// targets; an unregistered `tests/*.rs` file would silently never run.
#[test]
fn every_test_file_is_registered() {
    let manifest = fs::read_to_string(repo("Cargo.toml")).expect("Cargo.toml is tracked");
    assert!(
        manifest
            .lines()
            .any(|line| line.trim() == "autotests = false"),
        "Cargo.toml must set `autotests = false` so every test target is explicit"
    );
    assert!(
        manifest.contains("name = \"config\"") && manifest.contains("path = \"tests/config.rs\""),
        "tests/config.rs must stay its own [[test]] target: it mutates process-global environment variables"
    );
    let integration = fs::read_to_string(repo("tests/integration.rs"))
        .expect("tests/integration.rs must aggregate the integration test modules");
    assert!(
        !integration.contains("mod config;"),
        "tests/config.rs must not be declared inside tests/integration.rs: it mutates process-global environment variables"
    );
    let mut files: Vec<String> = fs::read_dir(repo("tests"))
        .expect("tests directory is readable")
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "rs" {
                return None;
            }
            path.file_name()?.to_str().map(str::to_string)
        })
        .filter(|name| name != "integration.rs")
        .collect();
    files.sort();
    assert!(!files.is_empty(), "tests directory must contain test files");
    for file in files {
        let stem = file.trim_end_matches(".rs");
        let registered_target = manifest.contains(&format!("path = \"tests/{file}\""));
        let declared_module = integration.contains(&format!("mod {stem};"));
        assert!(
            registered_target || declared_module,
            "tests/{file} is neither an explicit [[test]] target in Cargo.toml nor `mod {stem};` in tests/integration.rs"
        );
    }
}

fn run_change_classifier(paths: &[&str]) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let script = repo("scripts/ci-changes.sh");
    let input = if paths.is_empty() {
        String::new()
    } else {
        format!("{}\n", paths.join("\n"))
    };
    let mut child = Command::new(&script)
        .arg("--from-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("failed to run {}: {error}", script.display()));
    child
        .stdin
        .take()
        .expect("classifier stdin is piped")
        .write_all(input.as_bytes())
        .expect("write classifier input");
    let output = child.wait_with_output().expect("wait for classifier");
    assert!(
        output.status.success(),
        "{} --from-stdin failed with {}: {}",
        script.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("classifier output is UTF-8")
}

fn run_classifier_in(dir: &Path, event: &str) -> String {
    let script = repo("scripts/ci-changes.sh");
    let output = std::process::Command::new(&script)
        .current_dir(dir)
        .env("GITHUB_EVENT_NAME", event)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run {} in {}: {error}",
                script.display(),
                dir.display()
            )
        });
    assert!(
        output.status.success(),
        "{} in {} failed with {}: {}",
        script.display(),
        dir.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("classifier output is UTF-8")
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("failed to run git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn expected_output(rust: bool, frontend: bool, generated: bool) -> String {
    format!("rust={rust}\nfrontend={frontend}\ngenerated={generated}\n")
}

type ClassifierCase = (&'static str, &'static [&'static str], (bool, bool, bool));

#[test]
fn ci_changes_classifier_routes_every_change_bucket() {
    let cases: &[ClassifierCase] = &[
        (
            "docs-only",
            &[
                "docs/architecture/deployment.md",
                "README.md",
                "odd/tasks/foo.md",
                "design/a.html",
            ],
            (false, false, false),
        ),
        (
            "pure frontend",
            &["frontend/src/routes/+page.svelte"],
            (false, true, false),
        ),
        (
            "frontend lockfile",
            &["frontend/package-lock.json"],
            (false, true, true),
        ),
        (
            "frontend generated schema",
            &["frontend/src/lib/api/schema.d.ts"],
            (false, true, true),
        ),
        (
            "rust backend",
            &["src/sales/service.rs"],
            (true, false, true),
        ),
        (
            "ci workflow",
            &[".github/workflows/ci.yml"],
            (true, true, true),
        ),
        (
            "classifier script",
            &["scripts/ci-changes.sh"],
            (true, true, true),
        ),
        ("manifest", &["Cargo.toml"], (true, false, true)),
        ("unknown root file", &["Makefile"], (true, false, true)),
        ("empty input", &[], (true, true, true)),
    ];

    for (name, paths, (rust, frontend, generated)) in cases {
        let actual = run_change_classifier(paths);
        let expected = expected_output(*rust, *frontend, *generated);
        assert_eq!(actual, expected, "classifier output for {name}");
    }
}

/// A code-to-docs rename must keep the deleted code path in the diff, non-ASCII
/// paths must not become quoted octal escapes, and a non-pull-request event
/// without `--from-stdin` must fail safe and enable every job.
#[test]
fn ci_changes_classifier_is_rename_safe_and_fails_safe_without_stdin() {
    let script = fs::read_to_string(repo("scripts/ci-changes.sh"))
        .expect("scripts/ci-changes.sh is tracked");
    for required in [
        "core.quotepath=false",
        "--no-renames",
        "git -c core.quotepath=false diff --no-renames --name-only HEAD^1 HEAD",
    ] {
        assert!(
            script.contains(required),
            "scripts/ci-changes.sh must pass `{required}` to git"
        );
    }
    let output = std::process::Command::new(repo("scripts/ci-changes.sh"))
        .env("GITHUB_EVENT_NAME", "push")
        .output()
        .expect("run scripts/ci-changes.sh without --from-stdin");
    assert!(
        output.status.success(),
        "classifier failed under GITHUB_EVENT_NAME=push: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("classifier output is UTF-8"),
        expected_output(true, true, true),
        "non-pull-request events must fail safe and enable every job"
    );
}

/// Runs the classifier against real merge commits in a throwaway repository:
/// missing `HEAD^2`, code-to-docs renames, and non-ASCII paths must all keep
/// their intended fail-safe routing.
#[test]
fn ci_changes_classifier_runs_against_real_git_history() {
    struct TempRepo(PathBuf);
    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let temp =
        TempRepo(std::env::temp_dir().join(format!("organox-cls-probe-{}", std::process::id())));
    fs::create_dir_all(&temp.0).expect("create temporary git repository");
    run_git(&temp.0, &["init", "-q", "-b", "main"]);
    run_git(&temp.0, &["config", "user.email", "probe@example.invalid"]);
    run_git(&temp.0, &["config", "user.name", "Classifier Probe"]);
    run_git(&temp.0, &["config", "commit.gpgsign", "false"]);

    fs::create_dir_all(temp.0.join("src")).expect("create src directory");
    fs::write(temp.0.join("src/foo.rs"), "fn main() {}\n").expect("write src/foo.rs");
    run_git(&temp.0, &["add", "-A"]);
    run_git(&temp.0, &["commit", "-q", "-m", "root"]);

    assert_eq!(
        run_classifier_in(&temp.0, "pull_request"),
        expected_output(true, true, true),
        "a commit without HEAD^2 must fail safe"
    );

    run_git(&temp.0, &["checkout", "-q", "-b", "rename"]);
    fs::create_dir_all(temp.0.join("docs")).expect("create docs directory");
    run_git(&temp.0, &["mv", "src/foo.rs", "docs/foo.md"]);
    run_git(&temp.0, &["commit", "-q", "-m", "rename source to docs"]);
    run_git(&temp.0, &["checkout", "-q", "main"]);
    fs::write(temp.0.join("README.md"), "probe\n").expect("write README.md");
    run_git(&temp.0, &["add", "-A"]);
    run_git(&temp.0, &["commit", "-q", "-m", "diverge main"]);
    run_git(
        &temp.0,
        &["merge", "-q", "--no-ff", "rename", "-m", "Merge rename"],
    );
    assert_eq!(
        run_classifier_in(&temp.0, "pull_request"),
        expected_output(true, false, true),
        "a code-to-docs rename must keep Rust enabled"
    );

    run_git(&temp.0, &["checkout", "-q", "-b", "frontend"]);
    fs::create_dir_all(temp.0.join("frontend")).expect("create frontend directory");
    fs::write(temp.0.join("frontend/café.ts"), "export {};\n").expect("write non-ASCII path");
    run_git(&temp.0, &["add", "-A"]);
    run_git(&temp.0, &["commit", "-q", "-m", "add frontend file"]);
    run_git(&temp.0, &["checkout", "-q", "main"]);
    fs::write(temp.0.join("notes.txt"), "diverge\n").expect("write notes.txt");
    run_git(&temp.0, &["add", "-A"]);
    run_git(&temp.0, &["commit", "-q", "-m", "diverge main again"]);
    run_git(
        &temp.0,
        &["merge", "-q", "--no-ff", "frontend", "-m", "Merge frontend"],
    );
    assert_eq!(
        run_classifier_in(&temp.0, "pull_request"),
        expected_output(false, true, false),
        "a non-ASCII frontend path must stay unquoted and route to frontend only"
    );
}

/// The repository ruleset requires all four CI jobs on every pull request, so
/// change detection lives inside the jobs instead of a `paths-ignore` filter.
#[test]
fn ci_jobs_depend_on_changes_job_and_keep_required_names() {
    let yml = ci_workflow();
    let changes = job_block(&yml, "changes");
    assert!(
        changes.contains("name: Detect changes"),
        "changes job must be named `Detect changes`"
    );
    assert!(
        changes.contains("fetch-depth: 2"),
        "changes job must check out with fetch-depth: 2 so HEAD^1 and HEAD^2 exist"
    );
    assert!(
        changes.contains("scripts/ci-changes.sh"),
        "changes job must run scripts/ci-changes.sh"
    );
    assert!(
        changes.contains("id: changes"),
        "classifier step needs an id so its outputs can be exported"
    );
    for flag in ["rust", "frontend", "generated"] {
        let expected = format!("{flag}: ${{{{ steps.changes.outputs.{flag} }}}}");
        assert!(
            changes.contains(&expected),
            "changes job must expose output `{flag}` from the classifier step"
        );
    }
    for (job_id, display_name, flag) in [
        ("lint", "Format and lints", "rust"),
        ("test", "Tests", "rust"),
        ("frontend", "Frontend", "frontend"),
        ("generated", "Generated files are current", "generated"),
    ] {
        let job = job_block(&yml, job_id);
        assert!(
            job.contains(&format!("name: {display_name}")),
            "{job_id} must keep its ruleset-required display name `{display_name}`"
        );
        assert!(
            job.lines().any(|line| line.trim() == "needs: changes"),
            "{job_id} must declare `needs: changes`"
        );
        let gate = format!("needs.changes.outputs.{flag} == 'true'");
        assert!(job.contains(&gate), "{job_id} must be gated on `{gate}`");
    }
}

/// An unquoted YAML sequence item starting with `*` is parsed as an alias token
/// instead of a glob.
#[test]
fn sequence_globs_are_quoted() {
    for (name, yml) in [("ci.yml", ci_workflow()), ("e2e.yml", workflow())] {
        for (index, line) in yml.lines().enumerate() {
            let Some(item) = line.trim_start().strip_prefix("- ") else {
                continue;
            };
            let item = item.trim();
            if !item.contains('*') {
                continue;
            }
            let quoted = (item.starts_with('\'') && item.ends_with('\''))
                || (item.starts_with('"') && item.ends_with('"'));
            assert!(
                quoted,
                "{name}:{}: quote YAML sequence glob `{item}`",
                index + 1
            );
        }
    }
}

fn markdown_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("read docs entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            markdown_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            files.push(path);
        }
    }
}

fn workflow_line_spans(yml: &str) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = yml.lines().collect();
    let mut spans = Vec::new();
    let mut start: Option<usize> = Some(1);
    let mut in_jobs = false;
    for (index, line) in lines.iter().enumerate() {
        let line_no = index + 1;
        if line.trim_end() == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        let is_job_key = line.starts_with("  ")
            && !line.starts_with("   ")
            && line.trim_end().ends_with(':')
            && !line.trim_start().starts_with('#');
        if is_job_key && let Some(previous) = start.replace(line_no) {
            spans.push((previous, line_no - 1));
        }
    }
    if let Some(previous) = start {
        spans.push((previous, lines.len()));
    }
    spans
}

/// Every citation in `docs/**/*.md` must point inside one workflow region:
/// the header or a single job block, or run through the final line as a
/// whole-workflow range.
#[test]
fn every_doc_workflow_citation_lands_in_one_region() {
    let ci = ci_workflow();
    let e2e = workflow();
    let ci_spans = workflow_line_spans(&ci);
    let e2e_spans = workflow_line_spans(&e2e);
    let workflows = [
        ("ci.yml", ci.lines().count(), ci_spans.as_slice()),
        ("e2e.yml", e2e.lines().count(), e2e_spans.as_slice()),
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    markdown_files(&root.join("docs"), &mut files);
    assert!(
        !files.is_empty(),
        "docs directory must contain markdown files"
    );
    let mut checked = 0;
    for path in files {
        let doc_name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let doc = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
        for (workflow_name, last, spans) in workflows {
            let needle = format!("{workflow_name}:");
            let mut rest = doc.as_str();
            while let Some(index) = rest.find(&needle) {
                let after = &rest[index + needle.len()..];
                let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
                if digits.is_empty() {
                    rest = after;
                    continue;
                }
                let start: usize = digits.parse().expect("workflow line number");
                let tail = &after[digits.len()..];
                let mut end = start;
                let mut consumed = 0;
                if let Some(range_rest) = tail.strip_prefix('-') {
                    let end_digits: String = range_rest
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    if !end_digits.is_empty() {
                        end = end_digits.parse().expect("workflow range end");
                        consumed = 1 + end_digits.len();
                    }
                }
                assert!(
                    start >= 1,
                    "{doc_name}: {workflow_name}:{start} must be 1-based"
                );
                assert!(
                    end >= start,
                    "{doc_name}: {workflow_name}:{start}-{end} has reversed bounds"
                );
                assert!(
                    end <= last,
                    "{doc_name}: {workflow_name}:{start}-{end} points past the {last}-line workflow"
                );
                assert!(
                    end == last || spans.iter().any(|(s, e)| start >= *s && end <= *e),
                    "{doc_name}: {workflow_name}:{start}-{end} crosses a workflow region; valid spans: {spans:?}"
                );
                checked += 1;
                rest = &tail[consumed..];
            }
        }
    }
    assert!(
        checked > 0,
        "docs must reference workflow line numbers so this guard is not vacuous"
    );
}
