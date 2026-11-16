#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
export NJORUN_BUILD_VARIANT=recovery
exec "$ROOT/experiments/p4-build/build.sh" "$@"
