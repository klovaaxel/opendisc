# OpenDisc

OpenDisc is an open-source disc golf score tracking project.

The Rust API owns the scoring logic. Domain rules live in that process. Clients stay thin.

The database is embedded SQLite on one node.

The public HTTP API is versioned. `/v1` is the current experience API. A breaking change gets `/v2`, with an overlap while old clients catch up.

Public auth uses WorkOS AuthKit for email, Apple, and Google. The Rust API verifies the AuthKit token once, then issues an OpenDisc session. Native client details are not decided yet.

`/v1` requests have a 1 second time limit. Auth routes exist: `POST /v1/login`, `GET /v1/session`, and `POST /v1/logout`. Scoring routes are not implemented yet.

Login accepts a WorkOS AuthKit access token, maps the WorkOS user id to an OpenDisc user, and returns an opaque OpenDisc session. Later `/v1` requests use that session. Sessions expire after 7 days of idle time or 30 days total. Set `WORKOS_CLIENT_ID`, and optionally `WORKOS_ISSUER` and `WORKOS_JWKS_URL`, before login can succeed. `OPENDISC_DATABASE` selects the SQLite file.

A test-only login screen is served at `/test/login`. It is not a product UI. Start the API, open `http://127.0.0.1:3000/test/login`, and sign in with WorkOS AuthKit hosted login. The screen exchanges the AuthKit code, then posts the access token to `POST /v1/login` and uses the returned OpenDisc session for `GET /v1/session` and `POST /v1/logout`. Those test-screen routes sit outside `/v1` because a live WorkOS code exchange can take longer than the `/v1` one-second timeout.

To try the test screen against WorkOS Staging, set `WORKOS_CLIENT_ID` and `WORKOS_API_KEY`, and register this redirect URI on the Staging AuthKit application:

`http://127.0.0.1:3000/test/login/callback`

`WORKOS_API_KEY` stays in the environment. Do not commit it. Optional overrides: `WORKOS_REDIRECT_URI`, `WORKOS_API_BASE`, `OPENDISC_BIND`.

## Layout

- `crates/opendisc-core` — domain core and SQLite
- `crates/opendisc-v1` — `/v1` HTTP adapter
- `crates/opendisc-api` — process entry

## Checks

CI fails unless the commands in [CONTRIBUTING.md](CONTRIBUTING.md) pass.

## License

MIT. See [LICENSE](LICENSE).
