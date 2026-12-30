# Agent notes

Read [README.md](README.md) for the locked stack. Do not reopen a locked decision unless asked.

- Domain rules live in `crates/opendisc-core`. The `/v1` adapter lives in `crates/opendisc-v1` and calls the core. `crates/opendisc-api` is the process entry.
- Until `GLOSSARY.md` exists, ask when round, card, player, or account is ambiguous.
- Public items get rustdoc.
- A code change is done when a check fails on the missing behaviour and then passes.
- Checks: [CONTRIBUTING.md](CONTRIBUTING.md).
