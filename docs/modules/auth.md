# Authentication and access

The server hosts [authkit](https://github.com/zazhedho/authkit-rs#readme) for authentication, sessions and role-based
permissions. The library does not read environment variables. The host parses configuration, connects PostgreSQL and
Redis, runs authkit migrations before project migrations, and gives authkit an SMTP or custom mailer. See authkit's
README for token rules, payloads, error envelopes and guard behavior.

## Host configuration

| Variables | Purpose |
|---|---|
| `APP_NAME` | Required. Names the service in emails and separates its tokens and Redis keys from other services. |
| `JWT_SECRET` | Required signing secret; at least 32 characters. |
| `REGISTRATION_ENABLED`, `REGISTER_OTP_ENABLED` | Enable or disable registration and require email OTP. Both default to `true`. |
| `PASSWORD_RESET_URL` | Frontend URL used in reset messages; required when a mailer is configured. |
| `SMTP_HOST`, `SMTP_PORT`, `SMTP_TLS`, `SMTP_USERNAME`, `SMTP_PASSWORD`, `SMTP_FROM` | SMTP sender. Compose uses Mailpit on `127.0.0.1:11025` for local development. |
| `SENDER_URL`, `SENDER_API_KEY`, `SENDER_ID` | Service-sender integration; when `SENDER_URL` is set, `SMTP_*` is ignored. |
| `TRUSTED_PROXIES` | Comma-separated proxy IPs or CIDRs used for client IP rate limits. |
| `REDIS_URL` or `REDIS_HOST` | Redis 6.2 or newer is required for sessions, limits, OTP and reset tokens. |

The service-sender takes precedence over SMTP. Outside local Mailpit, use TLS for SMTP and HTTPS for service-sender.
Never log passwords, API keys, tokens, OTPs, reset links or connection URLs. If Redis is unavailable, protected routes
and `/readyz` return 503.

## Commands

| Command | Purpose |
|---|---|
| `make services-up` | Start PostgreSQL, Redis and Mailpit. |
| `make migrate` | Run authkit migrations, then project migrations. |
| `make create-superadmin EMAIL=... NAME=...` | Create the first superadmin; enter its password on stdin. |
| `make set-password EMAIL=...` | Set a user's password and revoke its sessions. |
| `make run` | Start the HTTP service. |
| `make test` | Run tests, including the Mailpit OTP flow. |
| `make sqlx-prepare` / `make sqlx-check` | Refresh or verify SQLx metadata after both migration sets run. |

The first superadmin is created by `make create-superadmin`. Create roles through the API. Define permissions only in
project migrations, then grant them to roles through the role API as a superadmin.

## Routes

All routes use the `/api` prefix. Product permissions are listed in [product](product.md).

| Method and route | Access |
|---|---|
| `POST /api/auth/register/otp` | Public; enabled with OTP registration. |
| `POST /api/auth/register` | Public; registration must be enabled. |
| `POST /api/auth/login` | Public. |
| `POST /api/auth/refresh` | Public; requires a refresh token. |
| `POST /api/auth/password/forgot` | Public; requires a configured mailer. |
| `POST /api/auth/password/reset` | Public; requires a configured mailer. |
| `POST /api/auth/logout` | Signed in. |
| `GET /api/auth/me` | Signed in. |
| `PUT /api/auth/me` | Signed in. |
| `PUT /api/auth/password` | Signed in. |
| `GET /api/auth/sessions` | Signed in. |
| `DELETE /api/auth/sessions/{id}` | Signed in; ends one session. |
| `DELETE /api/auth/sessions` | Signed in; ends other sessions. |
| `GET /api/users` | `users:list`. |
| `POST /api/users` | `users:create`. |
| `GET /api/users/{id}` | `users:view`. |
| `PUT /api/users/{id}` | `users:update`. |
| `DELETE /api/users/{id}` | `users:delete`. |
| `GET /api/roles` | `roles:view`. |
| `POST /api/roles` | `roles:create`. |
| `GET /api/roles/{id}` | `roles:view`. |
| `PUT /api/roles/{id}` | `roles:update`. |
| `DELETE /api/roles/{id}` | `roles:delete`. |
| `PUT /api/roles/{id}/permissions` | `roles:update`; replaces all permissions. |
| `GET /api/permissions` | `roles:view`. |
