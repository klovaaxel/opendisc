# OpenDisc

OpenDisc is an open-source disc golf score tracking project.

The Rust API owns the scoring logic. Domain rules live in that process. Clients stay thin.

The database is embedded SQLite on one node.

The public HTTP API is versioned. `/v1` is the current experience API. A breaking change gets `/v2`, with an overlap while old clients catch up.

Public auth uses WorkOS AuthKit for email, Apple, and Google. The Rust API verifies the AuthKit token once, then issues an OpenDisc session. Native client details are not decided yet.

## Checks

CI fails unless these pass:

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo audit
```

## License

MIT. See [LICENSE](LICENSE).
