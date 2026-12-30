# starter-kit-rust

A Rust service template that new projects copy. Read `README.md` for the structure and `docs/adding-a-module.md` before
adding a module.

## Rules

- **Never read `.env` files.** Use fake values, or the ones in `compose.yaml`.
- **Layers.** `domain` depends only on `async-trait`, `thiserror`, `time` and `uuid`. `api` and `infra` do not depend on
  each other. Only `crates/server` reads the environment. Modules do not import each other.
- `api` may use `authkit` for guards and `Scope`; `infra` may use it only as a dev-dependency, and `domain` must never
  depend on it.
- **Never weaken a guard to make code pass:** `crates/server/tests/architecture.rs`, the lints in `Cargo.toml`,
  `clippy.toml`, `deny.toml` and `.github/workflows/`. Stop and ask the owner when a rule blocks the work.
- **Secrets.** Types that hold a password or a connection URL do not implement `Debug`. Errors and logs never quote them.
- **Versions.** Use the newest stable release of Rust, crates, images and CI tools. When one must stay behind, say why.
- **Dependencies.** Versions live in `[workspace.dependencies]`. A copyleft license needs the owner's approval.
- **Comments** only explain what the code cannot show, in at most 2 lines.
- **Git.** Conventional Commits without attribution lines. Stage files by path; never `git add -A` or `git add .`. Never use
  `git stash`. Branch from `main` and open a pull request.

## Process

- Write a failing test before changing behavior, and see it fail for the expected reason.
- Find the root cause before fixing a bug.
- Get an independent review before merging, and a security review when a change touches authentication, permissions, input
  handling, secrets or infrastructure.

## Definition of done

- `make lint && make test && make sqlx-check` passes, and so does `cargo deny check` when dependencies changed.
- `.sqlx`, `.env.example`, `docs/modules/` and the Postman collection match the code.
