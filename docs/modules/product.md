# product

The reference module: CRUD, validation, a uniqueness rule, pagination, search and a cache.

Each route needs its matching permission. `superadmin` bypasses permission checks; the migration grants every
`products:*` permission to `admin`. Other roles need those permissions assigned by a superadmin.

| Route | Permission | Success | Errors |
|---|---|---|---|
| `POST /api/products` | `products:create` | 201 | 400, 401, 403, 409 |
| `GET /api/products?page=&limit=&search=` | `products:list` | 200 | 400, 401, 403 |
| `GET /api/products/{id}` | `products:view` | 200 | 400, 401, 403, 404 |
| `PUT /api/products/{id}` | `products:update` | 200, replaces every field | 400, 401, 403, 404, 409 |
| `DELETE /api/products/{id}` | `products:delete` | 200 without `data` | 400, 401, 403, 404 |

```bash
curl -sS localhost:8080/api/products -H 'content-type: application/json' \
  -H "authorization: Bearer $ACCESS_TOKEN" \
  -d '{"sku": "kp-01", "name": "Kopi Arabika", "price": 15000}'
```

```json
{"log_id": "…", "code": 201, "status": true, "message": "success",
 "data": {"id": "…", "sku": "KP-01", "name": "Kopi Arabika", "price": 15000,
          "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"}}
```

| Field | Rule |
|---|---|
| `sku` | 1–64 letters, digits, `-` or `_`; stored in upper case; unique |
| `name` | 1–200 characters |
| `price` | whole number, 0 or more |

- All fields are required, unknown fields are rejected, and `sku` and `name` are trimmed.
- Error codes: `required`, `too_long`, `invalid_format`, `out_of_range`, `conflict`; `bad_request` when the input cannot
  be read.
- `limit` defaults to 20 and may be at most 100. The newest product comes first.
- `search` finds text inside `sku` or `name` and ignores case. It scans the table; add a `pg_trgm` index when the table
  grows large.
- Deleting removes the row.

## Cache

`GET /api/products/{id}` is cached for `PRODUCT_CACHE_TTL_SECONDS` (default 60) under
`<APP_NAME>:product:v1:<id>`. Lists and missing products are not cached. Changing the cached fields needs a new version
in the key.

Updating or deleting a product removes its entry. A reader can still see the old product for up to the TTL when that
removal fails, or when a slow read stores its old copy just after the change. Do not use this pattern for data that must
never be stale.

The cache wrapper falls back to PostgreSQL after a cache-command failure, and logs each failure as a warning. Authkit
checks the Redis session before the product handler; if that check fails, the HTTP request returns 503.
