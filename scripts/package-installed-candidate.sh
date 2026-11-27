#!/usr/bin/env bash
set -euo pipefail
[[ $# == 3 ]] || { echo 'Usage: package-installed-candidate.sh BINARY METADATA OUTPUT' >&2; exit 2; }
source_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
for value in "$@"; do [[ "$value" == /* ]] || { echo 'Candidate paths must be absolute.' >&2; exit 2; }; done
export GIT_NO_REPLACE_OBJECTS=1
exec python3 -I -B "$source_root/tools/install/scripts/package-installed-candidate.py" ana-server "$source_root" "$@"
