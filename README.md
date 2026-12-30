# Starter Kit Rust

A template for Rust HTTP services: axum, PostgreSQL through sqlx, and Redis. The compiler enforces the
boundaries between layers, and one example module, `product`, shows every layer working.

Project API routes require a signed-in account. `/healthcheck` and `/readyz` are public.

## Quick start

You need [rustup](https://rustup.rs) (it installs the toolchain in `rust-toolchain.toml`), Docker and `jq`.

```bash
cp .env.example .env
openssl rand -base64 32 # paste the output into JWT_SECRET in .env
make services-up        # PostgreSQL on 15432, Redis on 16379, Mailpit on 11025 and 18025
make migrate
make create-superadmin EMAIL=admin@example.test NAME='Starter Admin' # type the password, it stays hidden
make run                # leave the server running; use a second terminal below
```

In a second terminal, sign in as the first superadmin and create a product. The password prompt stays hidden:

```bash
curl -sS localhost:8080/healthcheck
ADMIN_EMAIL=admin@example.test
printf 'Admin password: '
IFS= read -r -s ADMIN_PASSWORD
printf '\n'
ACCESS_TOKEN=$(printf '%s' "$ADMIN_PASSWORD" |
  jq -Rs --arg email "$ADMIN_EMAIL" '{email: $email, password: .}' |
  curl -sS localhost:8080/api/auth/login -H 'content-type: application/json' --data-binary @- |
  jq -r '.data.access_token')
unset ADMIN_PASSWORD
curl -sS localhost:8080/api/products -H 'content-type: application/json' \
  -H "authorization: Bearer $ACCESS_TOKEN" \
  -d '{"sku":"kp-01","name":"Kopi Arabika","price":15000}'
```

`make create-superadmin` creates the first superadmin account; the superadmin role bypasses permission checks. The
`admin` role starts with the service's product, user, and role permissions. Create additional roles through the API.
Permission definitions come only from project migrations; there is no permission-creation API. See
[authentication and access](docs/modules/auth.md) and the [product module](docs/modules/product.md).

`make test` starts PostgreSQL, Redis and Mailpit. It sets `TEST_REDIS_URL` and `TEST_MAILPIT_URL` to the local Compose
services; the OTP integration test reads only its unique message from Mailpit.

| Command | What it does |
|---|---|
| `make run` | run the server |
| `make migrate` | run authkit and project migrations |
| `make create-superadmin EMAIL=... NAME=...` | create the first superadmin; read the password from stdin |
| `make set-password EMAIL=...` | change a password and end its sessions; read the password from stdin |
| `make test` | start the services and run every test |
| `make test-unit` | tests that need neither PostgreSQL nor Redis |
| `make lint`, `make fmt` | check, or apply, formatting and clippy |
| `make sqlx-prepare` | refresh `.sqlx` after changing a query or a migration (needs `sqlx-cli`) |
| `make sqlx-check` | fail when `.sqlx` is out of date (CI runs it) |
| `make services-down` | stop the services and drop their data |
| `make hook-install` | lint on commit, lint and test on push |

```bash
cargo install sqlx-cli --version 0.9.1 --locked --no-default-features --features rustls,postgres,sqlx-toml
```

`jq` is also required by the SQLx Make targets to find authkit's migration directory from `cargo metadata`; it is
available on the Ubuntu CI runner.

## Structure

```text
crates/
├── domain/    entities, validation, services and repository traits; no framework
├── infra/     PostgreSQL and Redis implementations of the domain's traits
├── api/       routes, handlers, JSON shapes and middleware
└── server/    the binary: configuration, wiring, startup and shutdown
migrations/    SQL, embedded in the binary
.sqlx/         query metadata, so builds need no database
docs/          how to add a module, one page per module, the Postman collection
```

A module is a folder with the same name in `domain`, `infra` and `api`. To add one, follow
[Adding a module](docs/adding-a-module.md).

### Dependency rule

```text
server ──> api ────> domain
   └─────> infra ──> domain
```

- `domain` depends only on `async-trait`, `thiserror`, `time` and `uuid`.
- `api` and `infra` do not know each other. `server` joins them.
- `api` may use `authkit` for `can`, `signed_in` and `Scope`; `infra` uses it only in tests, and `domain` never uses it.
- Only `server` reads the environment. Other crates receive plain values.
- Modules do not import each other. Every module may use `shared` folders.

Cargo rejects an import that breaks the first two rules as long as each `Cargo.toml` is right.
`crates/server/tests/architecture.rs` checks those files, the last two rules and the migration names.

## Configuration

`.env.example` lists every variable with its default. Variables already set in the environment win over `.env`.
At startup every problem is reported at once, by variable name and without its value.

**Database.** Set either `DATABASE_URL`, or `DB_HOST`, `DB_PORT`, `DB_USERNAME`, `DB_PASS`, `DB_NAME` and `DB_SSLMODE`.
When `DATABASE_URL` is set, the others are not read at all. The pool settings `DB_MAX_CONNECTIONS` and
`DB_ACQUIRE_TIMEOUT_SECONDS` apply in both cases.

**Redis.** Version 6.2 or newer is required for sessions, rate limits, permission checks and the [product cache](docs/modules/product.md#cache). Set either
`REDIS_URL` or `REDIS_HOST`; when `REDIS_URL` is set, the other `REDIS_*` values are not read. Redis must be reachable at
startup. If it later becomes unavailable, `/readyz` and protected routes return 503; authentication cannot proceed until
Redis is back.

**Authentication and email.** `JWT_SECRET` is required and must contain at least 32 characters. Registration and email OTP
are enabled by default, so configure a mail sender and `PASSWORD_RESET_URL`. SMTP uses `SMTP_HOST` and `SMTP_FROM`;
`SMTP_TLS` accepts `starttls`, `tls` or `none` and defaults to `starttls`, and `SMTP_PORT` defaults to 587. For local
development, Compose starts Mailpit as the default SMTP server; its inbox is at `http://127.0.0.1:18025`.

Use `service-sender` by setting `SENDER_URL` and `SENDER_API_KEY`. When `SENDER_URL` is set, `SMTP_*` settings are
ignored. Use `http://` only for a service-sender on an internal network. On the service-sender side:

- If `SENDER_ID` is set, it must name a sender configured there.
- The host in `PASSWORD_RESET_URL` must be listed in its `EMAIL_RESET_URL_HOSTS`, and the URL must use `https://` unless
  it runs in development.

Set `REGISTRATION_ENABLED=false` to close registration, or `REGISTER_OTP_ENABLED=false` to allow registration without
email verification.

**Client addresses.** Login and other rate limits count per client IP. `X-Forwarded-For` is only believed when the
connection comes from an address in `TRUSTED_PROXIES` (IPs or CIDRs, separated by commas). List your reverse proxy there:
without it, everyone behind the proxy shares one address and one limit. List only proxies you run, because a trusted
address can claim any client IP.

## Responses

```json
{"log_id": "…", "code": 200, "status": true, "message": "success", "data": {}}
```

```json
{"log_id": "…", "code": 400, "status": false, "message": "Invalid request",
 "error": [{"field": "sku", "code": "required", "message": "sku is required"}]}
```

`log_id` equals the `X-Request-Id` response header and the `request_id` in the logs. A UUID sent in `X-Request-Id` is kept.
Lists add `total_data`, `total_pages`, `current_page`, `next_page`, `prev_page` and `limit`.

## Startup and shutdown

`server` loads the configuration, connects to PostgreSQL and Redis, migrates authkit and the project (unless
`RUN_MIGRATION=false`), then listens. `server migrate` runs both migrations and does not connect to Redis, but the
current configuration still requires `REDIS_URL` or `REDIS_HOST` and `JWT_SECRET` to be set.

The SQLx Make targets apply authkit migrations before project migrations. If `DEV_DATABASE_URL` points to a database
that does not exist, they create it; the default database is `starter_kit`.

On SIGINT or SIGTERM, `/readyz` answers 503 for `HTTP_SHUTDOWN_DELAY_SECONDS` while requests are still served. Then the
listener closes, running requests finish and the connections close. All of it must fit in
`HTTP_SHUTDOWN_TIMEOUT_SECONDS`; a request that needs longer is cut off.

| Exit code | When |
|---|---|
| 0 | clean shutdown, or `server migrate` finished |
| 1 | invalid arguments or configuration, startup failure, or shutdown timed out |

`/healthcheck` only says that the process answers. `/readyz` pings PostgreSQL and Redis within two seconds.

## Production

- **Put a reverse proxy in front.** `axum::serve` has no timeout for reading request headers, so slow clients could hold
  connections for a long time.
- The image runs as a non-root user and listens on `0.0.0.0`:

```bash
docker build -t my-service .
docker run --env-file .env -p 8080:8080 my-service
docker run --env-file .env my-service migrate
```

  Inside a container `127.0.0.1` is the container itself, so point `DB_HOST` and `REDIS_HOST` at your services, and set
  `SMTP_HOST` to the SMTP service name.
  Docker does not read `--env-file` like the server reads `.env`: quotes become part of the value, so leave them out there.
- `APP_ENV=production` logs JSON.
- **Rolling back.** An older image refuses to start on a database that has newer migrations. Start it with
  `RUN_MIGRATION=false`, and keep each migration compatible with the previous release.

## Starting a project from this template

1. Copy the files without `.git`, then run `git init`.
2. Set `APP_NAME` in `.env.example`, the project name in `compose.yaml` and the title of this file.
3. Add your first module with [the guide](docs/adding-a-module.md), using `product` as the reference.
4. Remove `product` once your own module works: its folders, its lines in the shared files, its migration, its docs
   and Postman requests, and `PRODUCT_CACHE_TTL_SECONDS`. Point the tests in `crates/server/src/app.rs` at your module,
   then run `make sqlx-prepare` against a fresh local database.
