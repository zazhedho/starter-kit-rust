# The services in compose.yaml. Tests and sqlx-cli read only DATABASE_URL.
DEV_DATABASE_URL := postgres://postgres:postgres@127.0.0.1:15432/starter_kit
DEV_REDIS_URL := redis://127.0.0.1:16379/0

.PHONY: run migrate create-superadmin set-password fmt lint test test-unit services-up services-down sqlx-prepare sqlx-check hook-install

run:
	cargo run -p server

migrate:
	cargo run -p server -- migrate

create-superadmin:
	cargo run -p server -- create-superadmin "$(EMAIL)" "$(NAME)"

set-password:
	cargo run -p server -- set-password "$(EMAIL)"

fmt:
	cargo fmt --all

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --all-features -- -D warnings

test: services-up
	DATABASE_URL=$(DEV_DATABASE_URL) TEST_REDIS_URL=$(DEV_REDIS_URL) cargo test --workspace --all-features

# Needs neither PostgreSQL nor Redis.
test-unit:
	cargo test -p domain -p api --all-features
	cargo test -p server config::tests
	cargo test -p server --test architecture

services-up:
	docker compose up -d --wait

services-down:
	docker compose down --volumes

sqlx-prepare: services-up
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx prepare --workspace -- --all-targets --all-features

# Fails when .sqlx does not match the queries and the migrations.
sqlx-check: services-up
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx migrate run
	DATABASE_URL=$(DEV_DATABASE_URL) cargo sqlx prepare --check --workspace -- --all-targets --all-features

hook-install:
	git config core.hooksPath .githooks
