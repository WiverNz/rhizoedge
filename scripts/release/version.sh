#!/usr/bin/env bash
# Prints the version a build of this checkout reports: X.Y.Z at its annotated
# release tag with clean code, X.Y.Z-dev.<commit>[.dirty] otherwise. Docker
# builds have no .git, so pass it in:
#   RHIZO_BUILD_VERSION=$(./scripts/release/version.sh) docker compose -f deploy/docker-compose.yml build
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
exec cargo run --quiet --locked --package rhizo-build-info --bin rhizo-version
