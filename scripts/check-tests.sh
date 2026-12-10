#!/bin/sh
# Offline code and benchmark-grader tests; run from any working directory.
set -eu
cd "$(dirname "$0")/.."

status=0
run() {
    printf '\nRunning %s\n' "$*"
    if ! "$@"; then
        printf 'FAILED %s\n' "$*" >&2
        status=1
    fi
}

run cargo test --workspace
run sh scripts/test-review.sh
run sh scripts/test-check.sh
run python3 -B scripts/test_agent_runs.py
run sh bench/shims/test-mark2-qwc-shim.sh
run python3 -B bench/shims/test-qwen-subscription-proxy.py
for suite in bench/tasks/*/selftest.sh; do
    run sh "$suite"
done
exit "$status"
