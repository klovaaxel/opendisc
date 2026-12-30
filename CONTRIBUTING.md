# Contributing

CI fails unless these pass:

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/check-crate-boundaries.py
cargo audit
```

`rust-toolchain.toml` pins the compiler. Commit `Cargo.lock`.
