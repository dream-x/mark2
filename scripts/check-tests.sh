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
unavailable() {
    echo "SKIP: $*" >&2
    if [ "$status" -eq 0 ]; then status=77; fi
}
if command -v node >/dev/null; then
    run node bench/viewer/test-url-state.mjs
else
    unavailable "viewer tests require node"
fi
run python3 bench/viewer/test_generate.py

# Avoid triggering a network bootstrap from the offline verifier.
venv=bench/uitest/.venv
if [ -x "$venv/bin/python" ] && [ -f "$venv/.bootstrap-stamp" ] &&
    [ "$(cat "$venv/.bootstrap-stamp")" = "$(cksum < bench/uitest/requirements.txt)" ]; then
    for suite in bench/tasks/*/selftest/run.sh bench/shared/*/selftest/run.sh; do
        [ -f "$suite" ] || continue
        run sh "$suite"
    done
else
    unavailable "UI tests require sh bench/uitest/bootstrap.sh"
fi
exit "$status"
