//! Deployment artifacts as contracts: `compose.prod.yaml` and its template.
//!
//! These are cheap structural tests, not a deployment. The rendered cases shell
//! out to `docker compose config`, which is the same path the operator runs, so
//! a value that never reaches the container fails here instead of in production.
//!
//! **Docker is a requirement, not an optional extra.** A suite that quietly
//! skips its only meaningful assertions and still reports green is worse than
//! one that fails, because the green is read as evidence. If Docker is missing,
//! these tests fail and say what to install. Set `ORGANOX_DEPLOY_TESTS=skip` to
//! turn the rendered cases off on purpose; the skip is then printed, not silent.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Whether `docker compose` can run, probed once per process.
fn docker_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("docker")
            .args(["compose", "version"])
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    })
}

/// Guard the rendered cases: return `false` only when the skip was asked for.
///
/// Panics with instructions otherwise, so a machine without Docker cannot report
/// a passing suite that asserted nothing.
fn require_docker() -> bool {
    match std::env::var("ORGANOX_DEPLOY_TESTS").as_deref() {
        Ok("skip") => {
            eprintln!("skipped on purpose: ORGANOX_DEPLOY_TESTS=skip");
            false
        }
        _ if docker_available() => true,
        _ => panic!(
            "these tests render compose.prod.yaml through `docker compose config`, \
             and Docker is not available. Install Docker, or set \
             ORGANOX_DEPLOY_TESTS=skip to leave the rendered checks out on purpose."
        ),
    }
}

/// Render `compose.prod.yaml` with a throwaway env file.
///
/// The caller must have passed [`require_docker`] first: this runs the CLI
/// without re-probing it.
///
/// Two isolation measures, both load-bearing:
///
///  * the temp directory is created **beside** `compose.prod.yaml`, because
///    compose loads the `.env` sitting next to the file and would otherwise read
///    the developer's own configuration; and
///  * the inheritable environment is cleared, because `docker compose` lets the
///    process environment win over the values written here. Without that, a shell
///    that exports `APP_COOKIE_SECURE=true` makes the S17 assertion fail against
///    a correct compose file.
fn render(env_body: &str) -> Result<serde_json::Value, String> {
    // A directory per call, not per process: tests run in parallel and a shared
    // path would let one test read another's env file.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let repo = root();
    let dir = repo.join(format!(".compose-test-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    // A panicking test leaves this behind; the sweep keeps the tree clean even
    // then, without relying on a Drop guard that could mask the failure.
    sweep_stale_test_dirs(&repo);
    // An empty `.env` next to the compose file: any project `.env` would be read
    // from here, so this is the file that neutralizes it.
    fs::write(dir.join(".env"), "").expect("write empty .env");
    let env_file = dir.join("deploy.env");
    fs::write(&env_file, env_body).expect("write env file");

    let out = Command::new("docker")
        .args(["compose", "-f"])
        .arg(repo.join("compose.prod.yaml"))
        .arg("--env-file")
        .arg(&env_file)
        .args(["config", "--format", "json"])
        .current_dir(&dir)
        .env_clear()
        .output()
        // `require_docker` already proved the binary runs; reaching here without
        // it means something removed Docker mid-run, so say that instead of a
        // bare panic from `expect`.
        .unwrap_or_else(|err| {
            panic!("`docker compose config` could not be spawned after a successful probe: {err}")
        });
    let _ = fs::remove_dir_all(&dir);

    if out.status.success() {
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Remove scratch directories a previous run abandoned mid-test.
///
/// Runs once per process and only removes directories owned by a **different**
/// process. Both parts matter: tests run in parallel, and a sweep that removed
/// its own siblings deleted a live test's `.env` mid-render, which is exactly
/// the interference the per-call directory exists to prevent.
fn sweep_stale_test_dirs(repo: &std::path::Path) {
    use std::sync::Once;
    static ONCE: Once = Once::new();

    ONCE.call_once(|| {
        let Ok(entries) = fs::read_dir(repo) else {
            return;
        };
        let own_pid = std::process::id().to_string();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // The exact shape this module creates: `.compose-test-<pid>-<seq>`,
            // both numeric. Anything else sharing the prefix belongs to the
            // developer and is never deleted.
            let Some(rest) = name.strip_prefix(".compose-test-") else {
                continue;
            };
            let Some((pid, seq)) = rest.split_once('-') else {
                continue;
            };
            let numeric = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
            if !numeric(pid) || !numeric(seq) || pid == own_pid {
                continue;
            }
            let _ = fs::remove_dir_all(entry.path());
        }
    });
}

/// `S14` — the server never migrates at startup. Only the `migrate` binary
/// embeds the migrations, so a restarting process cannot race itself.
#[test]
fn only_the_migrate_binary_embeds_migrations() {
    let migrate_bin = root().join("src/bin/migrate.rs");
    let mut offenders = Vec::new();

    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).expect("read src") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    walk(&root().join("src"), &mut sources);

    for file in &sources {
        if *file == migrate_bin {
            continue;
        }
        if fs::read_to_string(file).unwrap().contains("sqlx::migrate!") {
            offenders.push(file.display().to_string());
        }
    }

    assert!(
        offenders.is_empty(),
        "only the migrate binary may embed migrations, found them in: {offenders:?}"
    );
    assert!(
        fs::read_to_string(&migrate_bin)
            .unwrap()
            .contains("sqlx::migrate!(\"./migrations\")"),
        "the image would ship no migrations"
    );
}

/// `S16` — every key the template documents must actually be **read** by
/// something.
///
/// This started as "forwarded by compose", and the backup keys exposed the gap:
/// a knob documented in the template but consumed by nobody is a lie either way.
/// The contract is now "compose forwards it, or a host script reads it", which
/// covers the host-side settings the deployment needs (backup directory,
/// retention) without letting a dead key through.
#[test]
fn every_documented_env_key_is_consumed() {
    let template = fs::read_to_string(root().join(".env.prod.example")).unwrap();
    let compose = fs::read_to_string(root().join("compose.prod.yaml")).unwrap();

    // The host-side scripts, concatenated: a key is live if any of them reads it.
    let scripts: String = fs::read_dir(root().join("scripts"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| fs::read_to_string(entry.path()).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let mut missing = Vec::new();
    for raw in template.lines() {
        // A commented-out key is still a documented option.
        let line = raw.trim();
        let line = line.strip_prefix('#').map(str::trim).unwrap_or(line);
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let is_key = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !is_key || key == "POSTGRES_PASSWORD" {
            continue; // wired explicitly and covered by the rendering test
        }
        if !compose.contains(key) && !scripts.contains(key) {
            missing.push(key.to_string());
        }
    }

    assert!(
        missing.is_empty(),
        "documented in .env.prod.example but read by neither compose.prod.yaml nor any script: {missing:?}"
    );
}

/// `S2`, `S14`, `S16`, `S17` — the rendered contract.
///
/// One test, because each case needs a fresh `docker compose config` run over
/// the same file: the assertions are cheap and independent, the render is not.
#[test]
fn rendered_deployment_contract() {
    if !require_docker() {
        return;
    }
    let cfg = render("POSTGRES_PASSWORD=Sup3r_Secret\nDATABASE_URL=postgres://stray@elsewhere/x\n")
        .expect("compose must render with a password");

    // S16: one source. A stray DATABASE_URL in the environment cannot win.
    let derived = "postgres://organox:Sup3r_Secret@db:5432/organox";
    assert_eq!(
        cfg["services"]["db"]["environment"]["POSTGRES_PASSWORD"],
        "Sup3r_Secret"
    );
    for service in ["app", "migrate"] {
        assert_eq!(
            cfg["services"][service]["environment"]["DATABASE_URL"], derived,
            "{service} must derive DATABASE_URL from POSTGRES_PASSWORD"
        );
    }

    // S14: migrations are a one-shot step the server waits for.
    assert_eq!(
        cfg["services"]["migrate"]["entrypoint"],
        serde_json::json!(["migrate"])
    );
    assert_eq!(cfg["services"]["migrate"]["restart"], "no");
    assert_eq!(
        cfg["services"]["app"]["depends_on"]["migrate"]["condition"],
        "service_completed_successfully"
    );
    assert_eq!(
        cfg["services"]["app"]["depends_on"]["db"]["condition"],
        "service_healthy"
    );

    // S17: plain HTTP, so the cookie must not be marked Secure by default.
    assert_eq!(
        cfg["services"]["app"]["environment"]["APP_COOKIE_SECURE"],
        "false"
    );

    // #111: OpenAPI/Swagger UI must be disabled by default in production, and
    // explicit opt-in must reach the container.
    assert_eq!(
        cfg["services"]["app"]["environment"]["APP_ENABLE_DOCS"],
        "false"
    );
    let docs_enabled = render("POSTGRES_PASSWORD=Sup3r_Secret\nAPP_ENABLE_DOCS=true\n")
        .expect("compose must render with APP_ENABLE_DOCS=true");
    assert_eq!(
        docs_enabled["services"]["app"]["environment"]["APP_ENABLE_DOCS"],
        "true"
    );

    // Production defaults to `info` logging (not dev `debug`), while still
    // allowing an explicit override via `.env.prod`.
    assert_eq!(
        cfg["services"]["app"]["environment"]["APP_RUST_LOG"],
        "organox=info,tower_http=info,sqlx=warn"
    );
    let debug_logs = render("POSTGRES_PASSWORD=Sup3r_Secret\nAPP_RUST_LOG=organox=debug\n")
        .expect("compose must render with APP_RUST_LOG override");
    assert_eq!(
        debug_logs["services"]["app"]["environment"]["APP_RUST_LOG"],
        "organox=debug"
    );

    // Container logs must be bounded so production cannot exhaust host disk.
    for service in ["app", "db"] {
        assert_eq!(
            cfg["services"][service]["logging"]["driver"], "json-file",
            "{service} must configure json-file log rotation"
        );
        assert!(
            cfg["services"][service]["logging"]["options"]["max-size"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{service} must set logging max-size"
        );
        assert!(
            cfg["services"][service]["logging"]["options"]["max-file"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{service} must set logging max-file"
        );
    }

    // Postgres 18+ mounts the parent `/var/lib/postgresql` directory.
    let db_mounts: Vec<&str> = cfg["services"]["db"]["volumes"]
        .as_array()
        .expect("db volumes")
        .iter()
        .filter_map(|v| v["target"].as_str())
        .collect();
    assert!(
        db_mounts.contains(&"/var/lib/postgresql"),
        "db must mount /var/lib/postgresql, got: {db_mounts:?}"
    );

    // S2: production cannot collide with the development stack.
    assert_eq!(cfg["name"], "organox-prod");
    assert_eq!(cfg["volumes"]["db_data"]["name"], "organox-prod_db_data");
    assert!(
        cfg["services"]["db"].get("ports").is_none(),
        "the database must not be published"
    );
    let published: Vec<String> = cfg["services"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|service| {
            service
                .get("ports")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|port| port["published"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(published, ["3000"], "only the app may publish a port");
}

/// First-run setup happens in the browser (`/setup`), so `compose.prod.yaml`
/// carries no `bootstrap` service and no admin/user password env vars.
#[test]
fn compose_has_no_bootstrap_or_admin_password() {
    if !require_docker() {
        return;
    }

    let cfg = render("POSTGRES_PASSWORD=x\n").expect("compose must render with a password");
    let services = cfg["services"].as_object().expect("services");

    let mut service_names: Vec<&String> = services.keys().collect();
    service_names.sort();
    assert_eq!(
        service_names,
        vec!["app", "db", "migrate"],
        "compose.prod.yaml must define only db, migrate, and app (no bootstrap)"
    );

    assert_eq!(
        services["app"]["depends_on"]["db"]["condition"], "service_healthy",
        "app must wait for a healthy database"
    );
    assert_eq!(
        services["app"]["depends_on"]["migrate"]["condition"], "service_completed_successfully",
        "app must wait for migrations to complete"
    );

    // Neither `app` nor `migrate` may carry a user/admin password env var.
    // `DATABASE_URL` is the only allowed key containing `PASSWORD` (via `POSTGRES_PASSWORD`).
    for name in ["app", "migrate"] {
        let env = services[name]["environment"]
            .as_object()
            .expect("service must declare an environment");
        let offending: Vec<&String> = env
            .iter()
            .filter(|(key, _)| key.contains("PASSWORD") && *key != "DATABASE_URL")
            .map(|(key, _)| key)
            .collect();
        assert!(
            offending.is_empty(),
            "{name} must not carry a password in its environment: {offending:?}"
        );
    }
}

/// `S16` — a missing password refuses to render instead of starting a database
/// with an empty one.
#[test]
fn missing_postgres_password_fails_to_render() {
    if !require_docker() {
        return;
    }
    for body in ["APP_COOKIE_SECURE=false\n", "POSTGRES_PASSWORD=\n"] {
        let err = render(body).expect_err("compose must not render without a password");
        assert!(
            err.contains("required variable POSTGRES_PASSWORD"),
            "the error must name the variable, got: {err}"
        );
    }
}

/// Dev compose, prod compose, and CI must run the exact same Postgres image tag.
#[test]
fn postgres_image_tag_matches_across_compose_and_ci() {
    fn extract_pg_image(relative: &str) -> String {
        let content = fs::read_to_string(root().join(relative)).expect("file must exist");
        content
            .lines()
            .find_map(|line| {
                let trimmed = line.trim();
                let rest = trimmed.strip_prefix("image:")?.trim();
                rest.starts_with("postgres:").then(|| rest.to_string())
            })
            .unwrap_or_else(|| panic!("no postgres image tag found in {relative}"))
    }

    let prod = extract_pg_image("compose.prod.yaml");
    let dev = extract_pg_image("compose.yaml");
    let ci = extract_pg_image(".github/workflows/ci.yml");
    let e2e = extract_pg_image(".github/workflows/e2e.yml");

    assert_eq!(prod, dev, "compose.prod.yaml and compose.yaml must match");
    assert_eq!(prod, ci, "compose.prod.yaml and ci.yml must match");
    assert_eq!(prod, e2e, "compose.prod.yaml and e2e.yml must match");
}

/// Backup scripts must read `BACKUP_*` from `.env` safely (including unquoted
/// spaces in `BACKUP_ON_CALENDAR` and `$HOME` in `BACKUP_DIR`) while letting
/// explicit process env vars win.
#[test]
fn backup_env_loads_from_dotenv_and_respects_explicit_env() {
    let dir = std::env::temp_dir().join(format!("organox-backup-env-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");

    let env_file = dir.join(".env");
    fs::write(
        &env_file,
        "# comment\n\
         POSTGRES_PASSWORD=ignored\n\
         BACKUP_DIR=$HOME/custom-backups\n\
         BACKUP_ON_CALENDAR=*-*-* 04:30:00\n\
         BACKUP_DAILY_KEEP=7\n\
         BACKUP_MONTHLY_KEEP=6\n",
    )
    .expect("write .env");

    let helper = root().join("scripts/_backup-env.sh");
    let script = format!(
        "set -euo pipefail\nsource \"{}\"\nload_backup_env \"{}\"\n\
         printf 'DIR=%s\\nCAL=%s\\nDAILY=%s\\nMONTHLY=%s\\n' \
         \"$BACKUP_DIR\" \"$BACKUP_ON_CALENDAR\" \"$BACKUP_DAILY_KEEP\" \"$BACKUP_MONTHLY_KEEP\"",
        helper.display(),
        env_file.display()
    );

    let out = Command::new("bash")
        .args(["-c", &script])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", "/tmp/fakehome")
        .env("BACKUP_DAILY_KEEP", "99")
        .output()
        .expect("run bash helper");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "load_backup_env failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("DIR=/tmp/fakehome/custom-backups\n"),
        "{stdout}"
    );
    assert!(stdout.contains("CAL=*-*-* 04:30:00\n"), "{stdout}");
    assert!(stdout.contains("DAILY=99\n"), "{stdout}");
    assert!(stdout.contains("MONTHLY=6\n"), "{stdout}");
}

/// `latest_backup_archive` must choose the newest daily dump over the monthly
/// snapshot (ASCII `.` > `-` would otherwise pick `organox-YYYY-MM.dump`), and
/// fall back to monthly snapshots when no daily dumps exist.
#[test]
fn restore_check_prefers_latest_daily_over_monthly_snapshot() {
    let dir = std::env::temp_dir().join(format!("organox-backup-pick-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");

    for name in [
        "organox-2026-12.dump",
        "organox-2026-12-01.dump",
        "organox-2026-12-06.dump",
    ] {
        fs::write(dir.join(name), b"stub").expect("write dump");
    }

    let helper = root().join("scripts/_backup-env.sh");
    let pick = |d: &std::path::Path| {
        let cmd = format!(
            "set -euo pipefail\nsource \"{}\"\nlatest_backup_archive \"{}\"",
            helper.display(),
            d.display()
        );
        let out = Command::new("bash")
            .args(["-c", &cmd])
            .output()
            .expect("run latest_backup_archive");
        assert!(
            out.status.success(),
            "latest_backup_archive failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    assert!(
        pick(&dir).ends_with("/organox-2026-12-06.dump"),
        "must pick the newest daily dump over the monthly snapshot"
    );

    fs::remove_file(dir.join("organox-2026-12-01.dump")).unwrap();
    fs::remove_file(dir.join("organox-2026-12-06.dump")).unwrap();
    assert!(
        pick(&dir).ends_with("/organox-2026-12.dump"),
        "must fall back to monthly snapshot when no daily dumps exist"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Both `.env` (dev) and `.env.prod` (prod) must stay gitignored so database
/// passwords can never accidentally be committed.
#[test]
fn env_files_are_gitignored() {
    let gitignore = fs::read_to_string(root().join(".gitignore")).expect(".gitignore exists");
    let lines: Vec<&str> = gitignore.lines().map(str::trim).collect();
    assert!(lines.contains(&".env"), ".gitignore must ignore .env");
    assert!(
        lines.contains(&".env.prod"),
        ".gitignore must ignore .env.prod"
    );
}
