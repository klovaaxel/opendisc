# OpenDisc

OpenDisc is an open-source disc golf score tracking project.

The Rust API owns the scoring logic. Domain rules live in that process. Clients stay thin.

The database is embedded SQLite on one node.

The public HTTP API is versioned. `/v1` is the current experience API. A breaking change gets `/v2`, with an overlap while old clients catch up.

Public auth uses WorkOS AuthKit for email, Apple, and Google. The Rust API verifies the AuthKit token once, then issues an OpenDisc session. The iPhone app uses AuthKit with PKCE, then `POST /v1/login`. The app never holds a WorkOS API key.

`/v1` requests have a 1 second time limit. Auth routes exist: `POST /v1/login`, `GET /v1/session`, and `POST /v1/logout`. Live-score routes list prerecorded courses, create and start a round, save hole scores, read the shared card, and stream card-revision notices.

Login accepts a WorkOS AuthKit access token, maps the WorkOS user id to an OpenDisc user, and returns an opaque OpenDisc session. Later `/v1` requests use that session. Sessions expire after 7 days of idle time or 30 days total. Set `WORKOS_CLIENT_ID`, and optionally `WORKOS_ISSUER` and `WORKOS_JWKS_URL`, before login can succeed. `OPENDISC_DATABASE` selects the SQLite file.

A test-only login screen is served at `/test/login`. It is not a product UI. Start the API, open `http://127.0.0.1:3000/test/login`, and sign in with WorkOS AuthKit hosted login. The screen exchanges the AuthKit code, then posts the access token to `POST /v1/login` and uses the returned OpenDisc session for `GET /v1/session` and `POST /v1/logout`. Those test-screen routes sit outside `/v1` because a live WorkOS code exchange can take longer than the `/v1` one-second timeout.

To try the test screen against WorkOS Staging, set `WORKOS_CLIENT_ID` and `WORKOS_API_KEY`, and register this redirect URI on the Staging AuthKit application:

`http://127.0.0.1:3000/test/login/callback`

`WORKOS_API_KEY` stays in the environment. Do not commit it. Optional overrides: `WORKOS_REDIRECT_URI`, `WORKOS_API_BASE`, `OPENDISC_BIND`.

## Test container

Anyone with Docker can boot the API and the `/test/login` screen:

```
cp .env.example .env
docker compose up --build
```

Then open `http://127.0.0.1:3000/test/login`.

The image does not contain WorkOS keys. Supply them at startup in `.env` or the process environment. Empty values in `.env.example` are treated as unset.

| Variable | Needed for live login | Notes |
| --- | --- | --- |
| `WORKOS_CLIENT_ID` | yes | Runtime only |
| `WORKOS_API_KEY` | yes | Runtime only. Do not bake in or commit |
| `WORKOS_REDIRECT_URI` | yes for a reachable host | Must match Staging and the browser URL. The container binds `0.0.0.0:3000`, so set this to the callback the browser uses, for example `http://127.0.0.1:3000/test/login/callback` |
| `WORKOS_ISSUER` | no | Optional |
| `WORKOS_JWKS_URL` | no | Optional |
| `WORKOS_API_BASE` | no | Optional |
| `OPENDISC_BIND` | no | Image default `0.0.0.0:3000` |
| `OPENDISC_DATABASE` | no | Image default `/data/opendisc.db` on the `opendisc-data` volume |

Without `WORKOS_CLIENT_ID` and `WORKOS_API_KEY`, `/test/login` still loads and `/test/login/start` fails closed.

## Layout

- `crates/opendisc-core` — domain core and SQLite
- `crates/opendisc-v1` — `/v1` HTTP adapter
- `crates/opendisc-api` — process entry
- `ios/` — SwiftUI iPhone app

## iPhone app

The first client is a thin SwiftUI iPhone app. It signs in with WorkOS AuthKit using PKCE, stores the OpenDisc session in the Keychain, and talks to `/v1`.

```
cd ios
xcodegen generate
open OpenDisc.xcodeproj
```

The default API is `http://127.0.0.1:3000`. Override `OPENDISC_API_BASE_URL` in the scheme environment when the API is elsewhere. Register `opendisc://auth/callback` as a WorkOS redirect URI before a live AuthKit sign-in. Staging currently allows the test-login HTTP callbacks only.

The app shows one scorekeeper and hole-done scoring. A signed-in player whose OpenDisc user is already on the group can open the round with the round id. Join by round id and join code remains the fallback when a player was added by display name only.

## Checks

CI fails unless the commands in [CONTRIBUTING.md](CONTRIBUTING.md) pass.

## License

MIT. See [LICENSE](LICENSE).
