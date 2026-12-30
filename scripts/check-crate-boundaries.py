#!/usr/bin/env python3
"""Fail when workspace crate dependencies break the core / adapter split."""

from __future__ import annotations

import json
import subprocess
import sys

HTTP_CRATES = {"axum", "hyper", "http", "tokio", "tower"}
CORE = "opendisc-core"
V1 = "opendisc-v1"
API = "opendisc-api"


def declared_deps(package: dict) -> set[str]:
    return {dep["name"] for dep in package.get("dependencies", [])}


def main() -> int:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--no-deps"],
        text=True,
    )
    packages = {pkg["name"]: pkg for pkg in json.loads(raw)["packages"]}
    errors: list[str] = []

    for name in (CORE, V1, API):
        if name not in packages:
            errors.append(f"missing workspace crate {name}")

    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1

    core_deps = declared_deps(packages[CORE])
    v1_deps = declared_deps(packages[V1])
    api_deps = declared_deps(packages[API])

    banned_in_core = sorted((core_deps & HTTP_CRATES) | (core_deps & {V1, API}))
    if banned_in_core:
        errors.append(
            f"{CORE} must stay free of HTTP and adapters; found {', '.join(banned_in_core)}"
        )

    if CORE not in v1_deps:
        errors.append(f"{V1} must depend on {CORE}")
    if API in v1_deps:
        errors.append(f"{V1} must not depend on {API}")

    if V1 not in api_deps:
        errors.append(f"{API} must depend on {V1}")
    if CORE in api_deps and V1 not in api_deps:
        errors.append(f"{API} must reach the domain core through {V1}")

    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1

    print("crate boundaries ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
