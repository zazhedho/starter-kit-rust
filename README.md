# Starter Kit Rust

A template for Rust HTTP services: axum, PostgreSQL through sqlx, and optional Redis. The compiler enforces the
boundaries between layers, and one example module, `product`, shows every layer working.

> **There is no authentication yet.** Every example endpoint is open. The server listens on `127.0.0.1` by default;
> do not expose it before you protect its routes.

## Quick start

You need [rustup](https://rustup.rs) (it installs the toolchain in `rust-toolchain.toml`) and Docker.

```bash
cp .env.example .env
make services-up        # PostgreSQL on 15432, Redis on 16379
make run                # migrates, then serves on 127.0.0.1:8080
curl -s localhost:8080/api/products
```

| Command | What it does |
|---|---|
| `make run` | run the server |
| `make test` | start the services and run every test |
| `make test-unit` | tests that need neither PostgreSQL nor Redis |
| `make lint`, `make fmt` | check, or apply, formatting and clippy |
| `make sqlx-prepare` | refresh `.sqlx` after changing a query or a migration (needs `sqlx-cli`) |
| `make sqlx-check` | fail when `.sqlx` is out of date (CI runs it) |
| `make services-down` | stop the services and drop their data |
| `make hook-install` | lint on commit, lint and test on push |

```bash
cargo install sqlx-cli --version 0.9.1 --locked --no-default-features --features rustls,postgres
```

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
- Only `server` reads the environment. Other crates receive plain values.
- Modules do not import each other. `shared` folders are open to every module.

Cargo rejects an import that breaks the first two rules as long as each `Cargo.toml` is right.
`crates/server/tests/architecture.rs` checks those files, the last two rules and the migration names.

## Configuration

`.env.example` lists every variable with its default. Variables already set in the environment win over `.env`.
At startup every problem is reported at once, by variable name and without its value.

**Database.** Set either `DATABASE_URL`, or `DB_HOST`, `DB_PORT`, `DB_USERNAME`, `DB_PASS`, `DB_NAME` and `DB_SSLMODE`.
When `DATABASE_URL` is set, the others are not read at all. The pool settings `DB_MAX_CONNECTIONS` and
`DB_ACQUIRE_TIMEOUT_SECONDS` apply in both cases.

**Redis.** Optional. `REDIS_URL` or `REDIS_HOST` turns the [product cache](docs/modules/product.md#cache) on. When
`REDIS_URL` is set, the other `REDIS_*` values are not read. A configured Redis must be reachable at startup; if it fails
later, requests are served from PostgreSQL.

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

`server` loads the configuration, connects to PostgreSQL and Redis, migrates (unless `RUN_MIGRATION=false`), then listens.
`server migrate` only migrates and does not need Redis.

On SIGINT or SIGTERM, `/readyz` answers 503 for `HTTP_SHUTDOWN_DELAY_SECONDS` while requests are still served. Then the
listener closes, running requests finish and the connections close. All of it must fit in
`HTTP_SHUTDOWN_TIMEOUT_SECONDS`; a request that needs longer is cut off.

| Exit code | When |
|---|---|
| 0 | clean shutdown, or `server migrate` finished |
| 1 | invalid arguments or configuration, startup failure, or shutdown timed out |

`/healthcheck` only says that the process answers. `/readyz` also pings PostgreSQL. It ignores Redis, which is only a cache.

## Production

- **Put a reverse proxy in front.** `axum::serve` has no timeout for reading request headers, so slow clients could hold
  connections open.
- The image runs as a non-root user and listens on `0.0.0.0`:

```bash
docker build -t my-service .
docker run --env-file .env -p 8080:8080 my-service
docker run --env-file .env my-service migrate
```

  Inside a container `127.0.0.1` is the container itself, so point `DB_HOST` and `REDIS_HOST` at your services.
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
   then run `make services-down`, which drops the local data and its record of the old migration, and
   `make sqlx-prepare`.
