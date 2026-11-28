#!/usr/bin/env bash
set -euo pipefail
source_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
export GIT_NO_REPLACE_OBJECTS=1
exec python3 -I -B "$source_root/tools/install/scripts/package-installed-candidate.py" "$source_root" "$@"
