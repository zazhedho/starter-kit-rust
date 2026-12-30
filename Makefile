# The local services and test URLs from compose.yaml.
DEV_DATABASE_URL := postgres://postgres:postgres@127.0.0.1:15432/starter_kit
DEV_REDIS_URL := redis://127.0.0.1:16379/0
DEV_MAILPIT_URL := http://127.0.0.1:18025
AUTHKIT_DIR = $(shell cargo metadata --format-version 1 | jq -r '.packages[] | select(.name == "authkit") | .manifest_path' | head -n 1 | sed 's:/Cargo.toml$$::')

# Keeps a typed password off the screen; piped input is untouched.
HIDE_INPUT := if [ -t 0 ]; then echo 'Type the password and press Enter; it stays hidden.'; stty -echo; trap 'stty echo' EXIT; trap 'exit 130' INT TERM; fi

.PHONY: run migrate create-superadmin set-password fmt lint test test-unit services-up services-down ensure-database sqlx-prepare sqlx-check hook-install

run:
	cargo run -p server

migrate:
	cargo run -p server -- migrate

create-superadmin:
	@$(HIDE_INPUT); cargo run -p server -- create-superadmin "$$EMAIL" "$$NAME"

set-password:
	@$(HIDE_INPUT); cargo run -p server -- set-password "$$EMAIL"

fmt:
	cargo fmt --all

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --all-features -- -D warnings

test: services-up
	DATABASE_URL=$(DEV_DATABASE_URL) TEST_REDIS_URL=$(DEV_REDIS_URL) TEST_MAILPIT_URL=$(DEV_MAILPIT_URL) cargo test --workspace --all-features

# Needs neither PostgreSQL nor Redis.
test-unit:
	cargo test -p domain -p api --all-features
	cargo test -p server config::tests
	cargo test -p server --test architecture

services-up:
	docker compose up -d --wait

services-down:
	docker compose down --volumes

ensure-database: services-up
	@DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx database create --no-dotenv >/dev/null 2>&1 || \
		(DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate info --no-dotenv >/dev/null || \
		{ echo "Cannot create or connect to DEV_DATABASE_URL; check the PostgreSQL service and database permissions."; exit 1; })

sqlx-prepare: ensure-database
	@test -n "$(AUTHKIT_DIR)" || { echo "Cannot locate the authkit package with cargo metadata and jq."; exit 1; }
	cd "$(AUTHKIT_DIR)" && AUTHKIT_DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run --no-dotenv
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run --no-dotenv
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx prepare --workspace --no-dotenv -- --all-targets --all-features

# Fails when .sqlx does not match the queries and the migrations.
sqlx-check: ensure-database
	@test -n "$(AUTHKIT_DIR)" || { echo "Cannot locate the authkit package with cargo metadata and jq."; exit 1; }
	cd "$(AUTHKIT_DIR)" && AUTHKIT_DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run --no-dotenv
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run --no-dotenv
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx prepare --check --workspace --no-dotenv -- --all-targets --all-features

hook-install:
	git config core.hooksPath .githooks
