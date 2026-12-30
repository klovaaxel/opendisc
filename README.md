# OpenDisc

OpenDisc is an open-source disc golf score tracking project.

The Rust API owns the scoring logic. Domain rules live in that process. Clients stay thin.

The database is embedded SQLite on one node.

The public HTTP API is versioned. `/v1` is the current experience API. A breaking change gets `/v2`, with an overlap while old clients catch up.

Public auth uses WorkOS AuthKit for email, Apple, and Google. The Rust API verifies the AuthKit token once, then issues an OpenDisc session. Native client details are not decided yet.

`/v1` requests have a 1 second time limit. Scoring and auth routes are not implemented yet.

## Layout

- `crates/opendisc-core` — domain core and SQLite
- `crates/opendisc-v1` — `/v1` HTTP adapter
- `crates/opendisc-api` — process entry

## Checks

CI fails unless the commands in [CONTRIBUTING.md](CONTRIBUTING.md) pass.

## License

MIT. See [LICENSE](LICENSE).
