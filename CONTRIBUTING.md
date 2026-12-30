# Contributing

CI fails unless these pass:

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/check-crate-boundaries.py
cargo llvm-cov --workspace --locked --fail-under-lines 100
cargo audit
```

`rust-toolchain.toml` pins the compiler. Commit `Cargo.lock`.

If a pull request changes UI screens, include screenshots of the changed screens in the PR description. API-only pull requests do not need screenshots.

The `/v1` adapter rejects a request that takes longer than 1 second, and it rejects a body larger than 64 KiB. Auth routes `POST /v1/login`, `GET /v1/session`, and `POST /v1/logout` use the same timeout, body limit, coverage gate, and request-path tests. Live-score routes use those same checks. `GET /v1/rounds/{roundId}/events` returns a Server-Sent Events stream after the handler authorizes the reader; the 1 second limit covers that setup, and `GET` of the card stays the source of truth.

Login verification reads `WORKOS_CLIENT_ID` and optional `WORKOS_ISSUER` and `WORKOS_JWKS_URL`. Tests use a fake token verifier and a local JWKS server. They do not call live WorkOS.

The test login screen at `/test/login` is served by the API process. It needs `WORKOS_CLIENT_ID` and `WORKOS_API_KEY` for a live AuthKit try-out. Test-screen routes are outside `/v1`, so they are not bound by the `/v1` one-second timeout. Tests fake the WorkOS authenticate endpoint on a local server. They do not call live WorkOS.
