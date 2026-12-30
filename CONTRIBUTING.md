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

The `/v1` adapter rejects a request that takes longer than 1 second, and it rejects a body larger than 64 KiB. Scoring and auth routes are not implemented yet; when they land, they use the same timeout, body limit, coverage gate, and request-path tests.
