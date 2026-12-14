#!/bin/sh
# Exit 0 when both checks pass, 1 on failure, 77 when tooling is unavailable.
set -eu
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null 2>&1; then
    echo "SKIP lint: cargo unavailable" >&2
    exit 77
fi

status=0
check() {
    name=$1
    shift
    if ! cargo "$name" --version >/dev/null; then
        echo "SKIP lint: cargo $name unavailable" >&2
        if [ "$status" -eq 0 ]; then status=77; fi
    elif ! cargo "$name" "$@"; then
        echo "FAIL lint: cargo $name" >&2
        status=1
    fi
}

check fmt --all --check
check clippy --workspace --all-targets -- -D warnings
exit "$status"
