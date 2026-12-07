//! Create the first user (or any user) from the terminal.
//!
//! This is the only way to create users outside the API. There is no automatic
//! seed on server startup: seeding at boot leaves the password in plaintext in
//! `.env` forever, resurrects deleted users, and overwrites changed passwords.
//!
//! Usage:
//!   create-user --username owner --display-name "Store Owner" --role owner
//!   printf '%s' "$PW" | create-user --username owner --role owner --password-stdin
//!   printf '%s' "$PW" | create-user --username owner --display-name "Store Owner" --role owner --password-stdin --upsert
//!
//! `--upsert` creates the user, or resets the password of one who already
//! exists (revoking its sessions, keeping its role). It is what `make dev-user`
//! uses so a development database can carry one known account. It is a command
//! someone runs, not a boot seed: the reasoning above still holds.
//!
//! The password is never passed as an argument: it would be visible in `ps aux`.

use std::process::ExitCode;

use clap::Parser;
use organox::auth::model::Role;
use organox::auth::service as auth_service;
use organox::auth::{password, repository, validation};
use sqlx::postgres::PgPoolOptions;

#[derive(Parser, Debug)]
#[command(
    name = "create-user",
    about = "Create a user in the administrator",
    long_about = None
)]
struct Args {
    /// Login username (3..=32 ASCII letters, digits, '.', '_', '-')
    #[arg(long)]
    username: String,

    /// Public display name shown in the UI and operational documents (defaults to username)
    #[arg(long)]
    display_name: Option<String>,

    /// Optional staff email
    #[arg(long)]
    email: Option<String>,

    /// Role: owner or manager
    #[arg(long, value_parser = parse_role)]
    role: Role,

    /// Read the password from stdin instead of prompting interactively.
    /// Required in Docker (`docker compose exec -T`).
    #[arg(long)]
    password_stdin: bool,

    /// Create the user, or reset the password of an existing one.
    ///
    /// A reset revokes that user's sessions and leaves the role untouched.
    #[arg(long)]
    upsert: bool,

    /// Connection URL. If omitted, DATABASE_URL from the environment is used.
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
}

fn parse_role(raw: &str) -> Result<Role, String> {
    raw.parse::<Role>()
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    // Validate BEFORE connecting: there is no point opening a pool to
    // discover that the username, display name, or email is malformed.
    let username = validation::ValidatedUsername::parse(&args.username)?;
    let display_name = validation::ValidatedDisplayName::parse(
        args.display_name.as_deref().unwrap_or(username.as_str()),
    )?;
    let email = validation::parse_optional_email(args.email.as_deref())?;
    let plain = read_password(args.password_stdin)?;

    // `--upsert` goes through the service, which hashes on a blocking thread and
    // owns the transaction that also revokes sessions. Hashing here as well
    // would pay for argon2 twice and drop the second result.
    if args.upsert {
        let pool = connect(&args.database_url).await?;
        let outcome = auth_service::create_or_reset_user(
            &pool,
            &args.username,
            args.display_name.as_deref(),
            args.email.as_deref(),
            args.role,
            &plain,
        )
        .await
        .map_err(|err| err.to_string())?;
        drop(plain);

        match outcome {
            auth_service::UpsertOutcome::Created(_) => {
                println!("user created: {} (role {})", username.as_str(), args.role)
            }
            auth_service::UpsertOutcome::PasswordReset(_) => println!(
                "password reset: {} (role unchanged, sessions revoked)",
                username.as_str()
            ),
        }
        return Ok(());
    }

    // Hash before connecting: this is the expensive part and does not depend on the DB.
    eprintln!("generating hash (argon2id, this may take a second)...");
    let hash = password::hash(&plain)?;
    drop(plain);

    let pool = connect(&args.database_url).await?;

    let id = repository::create_user(
        &pool,
        repository::NewUser {
            username: &username,
            display_name: &display_name,
            email: email.as_ref(),
            password_hash: &hash,
            role: args.role,
        },
    )
    .await
    .map_err(|err| match err {
        repository::RepoError::UsernameTaken => {
            format!("username {} is already registered", username.as_str())
        }
        repository::RepoError::EmailTaken => format!(
            "email {} is already registered",
            email.as_ref().map(|e| e.as_str()).unwrap_or("")
        ),
        other => other.to_string(),
    })?;

    println!(
        "user created: {} ({}, role {})",
        username.as_str(),
        id,
        args.role
    );
    Ok(())
}

async fn connect(database_url: &str) -> Result<sqlx::PgPool, Box<dyn std::error::Error>> {
    Ok(PgPoolOptions::new()
        .max_connections(1)
        .connect(database_url)
        .await?)
}

/// Read the password from stdin or prompt on the console without echo.
fn read_password(from_stdin: bool) -> Result<String, Box<dyn std::error::Error>> {
    let plain = if from_stdin {
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)?;
        buf
    } else {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            return Err(
                "stdin is not a terminal: use --password-stdin to read the password from a pipe"
                    .into(),
            );
        }
        let first = rpassword::prompt_password("password: ")?;
        let second = rpassword::prompt_password("repeat password: ")?;
        if first != second {
            return Err("passwords do not match".into());
        }
        first
    };

    // Trim the newline added by `echo`.
    Ok(plain.trim_end_matches(['\r', '\n']).to_string())
}
