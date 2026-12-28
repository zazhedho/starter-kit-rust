# Migrations

```text
<UTC YYYYMMDDHHMMSS>_<module>_<change>.up.sql
<UTC YYYYMMDDHHMMSS>_<module>_<change>.down.sql
```

Get the timestamp with `date -u +%Y%m%d%H%M%S`. `crates/server/tests/architecture.rs` checks the names and that every
`up` has its `down`.

- One change per pair, for one module.
- Never edit a migration that has been applied anywhere. sqlx stores a checksum and refuses to start when it changes.
- If a later migration was merged before yours, give yours a newer timestamp.
- Run `make sqlx-prepare` after adding one, and commit `.sqlx`.
- The server only runs `up`. To revert the last one by hand:
  `DATABASE_URL=… cargo sqlx migrate revert`.
