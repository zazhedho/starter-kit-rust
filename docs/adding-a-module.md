# Adding a module

A module is a folder with the same name in `domain`, `infra` and `api`. This guide uses `order`; copy the shape of
`product` and keep only what your module needs. Work from the inside out, tests first.

## 1. Domain: `crates/domain/src/order/`

| File | Content |
|---|---|
| `entity.rs` | the entity, the input, and a `Valid…` type that only validation can create |
| `error.rs` | `OrderError`; keep a `Repository` variant for technical failures |
| `repository.rs` | the `OrderRepository` trait, written in the domain's terms |
| `service.rs` | `OrderService`, which holds `Arc<dyn OrderRepository>` |
| `fake.rs` | an in-memory repository for tests |
| `mod.rs` | private submodules and the public names; `fake` behind `#[cfg(any(test, feature = "testing"))]` |

Declare the module in `crates/domain/src/lib.rs`. Run `cargo test -p domain`.

## 2. Database: `migrations/` and `crates/infra/src/order/`

1. Add a migration pair, see [migrations/README.md](../migrations/README.md). Name each constraint you will handle. If
   routes need permissions, add fixed permission IDs and grant them to `admin` in this migration. Permission resources
   and actions must be non-empty and contain no colon.
2. Write `postgres.rs` with `sqlx::query_as!`, and translate database errors to `OrderError` in one function. Decide
   conflicts from the constraint name, not from a query before the insert: two requests can pass that check together.
3. Declare the module in `crates/infra/src/lib.rs`.
4. Run `make sqlx-prepare`, then commit `.sqlx` with your change. Until then the build reports that a query has no cached
   data.
5. Use `#[sqlx::test(migrations = false)]`; each test gets its own database. Call
   `crate::database::migrate_for_test(&pool).await` to run authkit migrations before project migrations.

## 3. API: `crates/api/src/order/`

| File | Content |
|---|---|
| `dto.rs` | request and response types; make request fields `Option` to report every missing one |
| `error.rs` | `impl From<OrderError> for ApiError` |
| `handler.rs` | thin handlers that use the extractors in `crate::extract` |
| `mod.rs` | `routes(service) -> Router` and the tests |

In `crates/api/src/lib.rs`, declare the module, add a field to `Services` and nest the routes. The compiler then points
at the two places that build `Services`: `crates/api/src/testing.rs`, where the new field gets the fake, and
`crates/server/src/app.rs`. In the module's tests, take `testing::services()` and replace only your own field.

Apply a permission to each method before merging its `MethodRouter`:

```rust
use authkit::can;
use axum::routing::{get, post};

get(list)
    .route_layer(can("orders", "list"))
    .merge(post(create).route_layer(can("orders", "create")))
```

In module tests, use `router_as(services(), None)` to check that the request returns 401. Give a test `Scope` a different
permission with `Scope::for_test` and check that the same request returns 403. Also check that the matching permission
reaches the handler. Keep the permission definitions in the module migration; the API does not create permission rows.

## 4. Wiring: `crates/server/src/app.rs`

Build the repository and the service in a small function, as `product_service` does, and set the new `Services` field.
Settings, if any, go in `config.rs` with a test, and in `.env.example`.

## 5. Finish

Add `docs/modules/order.md` and requests in the Postman collection, then run `make lint && make test && make sqlx-check`.

## Shared files

These are the only files outside the module's own folders that a new module edits:

- `crates/{domain,infra,api}/src/lib.rs`
- `crates/server/src/app.rs`, and `config.rs` with `.env.example` when it has settings
- `crates/api/src/testing.rs`
- a `shared` folder, when you move a helper there
- `migrations/`, `.sqlx/`, `docs/`

A helper moves to a `shared` folder when a second module needs it, not before.

## Using another module's data

Modules never import each other. When `order` needs a product's price, declare a trait for exactly that in `order`:

```rust
#[async_trait]
pub trait ProductPrices: Send + Sync {
    async fn price(&self, product_id: Uuid) -> Result<Option<i64>, OrderError>;
}
```

Implement it in `crates/infra/src/order/` with a query, or in `server` on top of `ProductService`, and pass it to
`OrderService::new`.

## When to cache

Start without a cache. Add one when the same rows are read far more often than they change and slightly old data is
acceptable. Copy `crates/infra/src/product/cached.rs`: it wraps the repository, so neither the service nor the handlers
change. Its limits are described in [product](modules/product.md#cache).
