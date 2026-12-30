# OpenDisc

OpenDisc is an open-source disc golf score tracking project.

The Rust API owns the scoring logic. Domain rules live in that process. Clients stay thin.

The database is embedded SQLite on one node.

The public HTTP API is versioned. `/v1` is the current experience API. A breaking change gets `/v2`, with an overlap while old clients catch up.

Public auth uses WorkOS AuthKit for email, Apple, and Google. The Rust API verifies the AuthKit token once, then issues an OpenDisc session. Native client details are not decided yet.

`/v1` requests have a 1 second time limit. Auth routes exist: `POST /v1/login`, `GET /v1/session`, and `POST /v1/logout`. Scoring routes are not implemented yet.

Login accepts a WorkOS AuthKit access token, maps the WorkOS user id to an OpenDisc user, and returns an opaque OpenDisc session. Later `/v1` requests use that session. Sessions expire after 7 days of idle time or 30 days total. Set `WORKOS_CLIENT_ID`, and optionally `WORKOS_ISSUER` and `WORKOS_JWKS_URL`, before login can succeed. `OPENDISC_DATABASE` selects the SQLite file.

## Layout

- `crates/opendisc-core` — domain core and SQLite
- `crates/opendisc-v1` — `/v1` HTTP adapter
- `crates/opendisc-api` — process entry

## Checks

CI fails unless the commands in [CONTRIBUTING.md](CONTRIBUTING.md) pass.

## License

MIT. See [LICENSE](LICENSE).
