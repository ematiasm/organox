# Development shortcuts. Commands assume `.env` exists (copy `.env.example`).

-include .env
# The bare `export` makes every variable `.env` defines (DATABASE_URL,
# DEV_PASSWORD, ...) part of the environment of every recipe below, not only of
# the recipes that use it. Deliberate: recipes like `migrate` and `dev-user`
# need DATABASE_URL in their environment, and make has no way to export a
# subset of what `-include` just read in. The comment on `dev-user` explains
# how that recipe keeps the password out of the command line make hands to the
# shell.
export

.PHONY: help dev check e2e fmt migrate db-reset dev-user prepare fe-schema

help: ## Show this help
	@grep -hE '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN{FS=":.*?## "};{printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'

dev: ## Start Postgres, apply migrations, and run backend (:3000) + frontend (:5173)
	scripts/dev.sh

check: ## Fast pre-commit gate (matches CI, no browser)
	cargo fmt --all --check
	SQLX_OFFLINE=true cargo clippy --all-targets -- -D warnings
	SQLX_OFFLINE=true cargo test
	npm --prefix frontend test
	npm --prefix frontend run check
	npm --prefix frontend run build

e2e: ## Run browser E2E suite in an ephemeral DB (optional: PROBE=drawer)
	scripts/e2e.sh $(PROBE)

fmt: ## Format Rust code
	cargo fmt --all

# Offline so the migrate binary builds before its own migration ran: otherwise
# the sqlx macros ask the database for the very schema this command adds.
migrate: ## Apply pending migrations to DATABASE_URL
	SQLX_OFFLINE=true cargo run --quiet --bin migrate

db-reset: ## Stop Postgres and WIPE development data
	@printf 'This wipes the development database. Type "yes" to continue: ' && read ans && [ "$$ans" = "yes" ]
	docker compose down -v
	docker compose up -d --wait
	cargo run --quiet --bin migrate

# DEV_PASSWORD arrives in this recipe's environment through the bare `export`
# at the top of this file, like every other variable `.env` defines: there is
# no per-target scoping in make to restore, and a second `export DEV_PASSWORD`
# here would only have repeated that fact. The recipe reads it from the
# environment with `$$DEV_PASSWORD`: make expands `$(VAR)` into the command
# line it hands to the shell, which would put the password in `ps` for the
# whole pipeline, and `$$VAR` leaves the expansion to the shell.
#
# A reset does not clear a failed-login lockout: if the account is locked, the
# next login is still rejected until the lock expires, so a rejected login
# right after this target is the lock at work, not a failed reset.
dev-user: ## Create or reset the dev user from .env: DEV_PASSWORD, DEV_USERNAME, DEV_DISPLAY_NAME, DEV_ROLE
	@test -n "$$DEV_PASSWORD" || (echo "missing DEV_PASSWORD in .env (see docs/auth.md)" && exit 1)
	@printf '%s' "$$DEV_PASSWORD" | cargo run --quiet --bin create-user -- \
		--username "$(or $(DEV_USERNAME),owner)" \
		--display-name "$(or $(DEV_DISPLAY_NAME),Store Owner)" \
		--role "$(or $(DEV_ROLE),owner)" \
		--password-stdin --upsert

prepare: ## Regenerate the sqlx query cache (commit .sqlx/)
	# Migrate the dev database first (sqlx-cli, no app compile needed): a new
	# migration must land and register in _sqlx_migrations before the macros
	# can prepare against its schema. Applying the SQL by hand instead leaves
	# the table created but unregistered, and the next migrate run fails with
	# "relation already exists".
	cargo sqlx migrate run
	# --all-targets matters: CI compiles with SQLX_OFFLINE=true and builds the
	# test targets too, so a query macro that lives only in tests/ must be cached.
	cargo sqlx prepare --workspace -- --all-targets

fe-schema: ## Regenerate openapi.json and frontend TS types
	cargo run --quiet --bin openapi > openapi.json
	npm --prefix frontend run prepare-schema
